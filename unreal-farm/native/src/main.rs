//! Native Rust plugin for `cadre.unreal-farm`.
//!
//! Forwards Unreal Engine build/cook/package calls to another machine's `cadre.unreal-build`
//! service exclusively through the kernel `cadre.peer` service on the Service Bus.

use async_trait::async_trait;
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, NativePlugin, PluginContext, PluginError, PluginManifestInfo,
    SdkError,
};
use serde_json::{json, Value};

const PLUGIN_ID: &str = "cadre.unreal-farm";
const SERVICE_ID: &str = "cadre.unreal-farm.service";
const PEER_PLUGIN: &str = "cadre.unreal-build";
const PEER_CONTRIBUTION: &str = "cadre.unreal-build.service";

const METHODS: &[(&str, bool)] = &[
    ("machines", false),
    ("build.start", true),
    ("cook.start", true),
    ("package.start", true),
    ("run.list", false),
    ("run.status", false),
    ("run.errors", false),
    ("run.log", false),
    ("run.cancel", true),
];

const NEXT_TOOLS: &[(&str, &str)] = &[
    ("build", "build"),
    ("cook", "cook"),
    ("package", "package"),
    ("build_status", "build_status"),
    ("build_errors", "build_errors"),
    ("build_log", "build_log"),
    ("list_builds", "list_runs"),
    ("cancel_build", "cancel_build"),
];

const PEER_TOOL_PREFIX: &str = "unreal_build__";
const FARM_TOOL_PREFIX: &str = "unreal_farm__";

fn retarget_tool_names(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let in_name = |c: char| c.is_alphanumeric() || c == '_';
    while let Some(at) = rest.find(PEER_TOOL_PREFIX) {
        let joined_left = rest[..at].chars().next_back().is_some_and(in_name)
            || out
                .chars()
                .next_back()
                .is_some_and(|c| at == 0 && in_name(c));
        out.push_str(&rest[..at]);
        let after = &rest[at + PEER_TOOL_PREFIX.len()..];
        let len = after.find(|c: char| !in_name(c)).unwrap_or(after.len());
        let name = &after[..len];
        let twin = if joined_left {
            None
        } else {
            NEXT_TOOLS.iter().find(|(peer, _)| *peer == name)
        };
        match twin {
            Some((_, farm)) => {
                out.push_str(FARM_TOOL_PREFIX);
                out.push_str(farm);
            }
            None => {
                out.push_str(PEER_TOOL_PREFIX);
                out.push_str(name);
            }
        }
        rest = &after[len..];
    }
    out.push_str(rest);
    out
}

fn retarget_next(mut result: Value, machine_id: &str) -> Value {
    if let Some(next) = result.get_mut("next") {
        if let Some(text) = next.as_str() {
            let text = retarget_tool_names(text);
            *next = Value::String(format!(
                "{text} The run is on machine {machine_id}: pass machineId {machine_id} to every \
                 unreal_farm__ call about it."
            ));
        }
    }
    result
}

fn required_text<'a>(params: &'a Value, key: &str) -> Result<&'a str, PluginError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .ok_or_else(|| PluginError::invalid_params("Invalid Unreal Farm request parameters."))
}

fn map_host_err(err: SdkError) -> PluginError {
    match err {
        SdkError::HostCall { code, message } => PluginError::new(code, message).retryable(),
        other => PluginError::new("PEER_UNAVAILABLE", other.to_string()).retryable(),
    }
}

struct UnrealFarmPlugin;

#[async_trait]
impl NativePlugin for UnrealFarmPlugin {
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
        if req.caller.is_relay {
            return Err(PluginError::new(
                "local-only",
                "Unreal Farm is driven from this machine's own session, not over a relay.",
            ));
        }
        let is_owner = req.caller.role.as_deref() == Some("owner");
        if !is_owner {
            return Err(PluginError::new(
                "owner-required",
                "Unreal Farm runs cooks on other machines as this machine's account, so it is \
                 owner-only. Ask this machine's owner, or run the build on this machine with the \
                 Unreal Build tools.",
            ));
        }
        let Some((method, writes)) = METHODS
            .iter()
            .find(|(name, _)| *name == req.method.as_str())
            .copied()
        else {
            return Err(PluginError::new(
                "UNKNOWN_METHOD",
                "Unknown Unreal Farm operation.",
            ));
        };
        if !req.params.is_object() && !req.params.is_null() {
            return Err(PluginError::invalid_params(
                "Invalid Unreal Farm request parameters.",
            ));
        }
        let params = if req.params.is_object() {
            req.params
        } else {
            json!({})
        };

        let local_machine_id = match ctx.machine_id() {
            Some(id) => id,
            None => ctx
                .call_service("cadre.peer", "machine_id", json!({}))
                .await
                .ok()
                .and_then(|r| r.value["machineId"].as_str().map(str::to_owned))
                .unwrap_or_else(|| "local".into()),
        };

        if method == "machines" {
            let reply = ctx
                .call_service("cadre.peer", "machines", json!({}))
                .await
                .map_err(map_host_err)?;
            return Ok(CallResponse::json(json!({
                "machineId": local_machine_id,
                "machines": reply.value.get("machines").cloned().unwrap_or_else(|| json!([])),
            })));
        }

        let machine_id = required_text(&params, "machineId")?;
        if machine_id == local_machine_id {
            return Err(PluginError::new(
                "SAME_MACHINE",
                "That is this machine. Run it here with the Unreal Build tools, which skip the relay.",
            ));
        }
        let remote_workspace = params
            .get("remoteWorkspace")
            .and_then(Value::as_str)
            .filter(|path| !path.trim().is_empty())
            .map_or_else(|| req.workspace.clone(), str::to_owned);
        let mut forwarded = params.clone();
        if let Some(object) = forwarded.as_object_mut() {
            object.remove("machineId");
            object.remove("remoteWorkspace");
            object.remove("_config");
        }
        let result = ctx
            .peer_call(json!({
                "machineId": machine_id,
                "workspacePath": remote_workspace,
                "pluginId": PEER_PLUGIN,
                "contributionId": PEER_CONTRIBUTION,
                "method": method,
                "params": forwarded,
            }))
            .await
            .map_err(map_host_err)?;
        let result = retarget_next(result, machine_id);
        Ok(CallResponse::json(json!({
            "machineId": machine_id,
            "workspace": remote_workspace,
            "wrote": writes,
            "result": result,
        })))
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(UnrealFarmPlugin).await {
        eprintln!("cadre-plugin-unreal-farm exited with error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retargets_whole_tool_names_and_leaves_unknown_and_joined_names_intact() {
        assert_eq!(
            retarget_tool_names(
                "Call unreal_build__build_status, unreal_build__list_builds, unreal_build__build_info, or x_unreal_build__build."
            ),
            "Call unreal_farm__build_status, unreal_farm__list_runs, unreal_build__build_info, or x_unreal_build__build."
        );
    }

    #[test]
    fn appends_machine_hint_to_next_field() {
        let out = retarget_next(
            json!({ "runId": "r-1", "next": "Poll unreal_build__build_status." }),
            "box-7",
        );
        assert_eq!(
            out["next"],
            json!("Poll unreal_farm__build_status. The run is on machine box-7: pass machineId box-7 to every unreal_farm__ call about it.")
        );
    }
}
