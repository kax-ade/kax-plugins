//! Native Rust agent-provider plugin worker executable for Claude (`cadre.claude`).

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use cadre_adapter::availability::AdapterAvailability;
use cadre_adapter::types::{
    AdapterCapabilities, AdapterError, AgentAdapter, AgentSession, SpawnOptions,
};
use cadre_adapter::Events;
use cadre_protocol::generated::{SessionMode, Vendor};
use cadre_provider_claude::claude_host::{
    discover_host, fallback_node_resolver, ClaudeHostAdapter, NodeResolver, CLAUDE_SPAWN, HOST_ENV,
};
use cadre_provider_ipc::protocol::{Capability, Peer, WorkerCapabilities};
use cadre_provider_worker::{run_worker, WorkerDriverConfig};

/// Returned when `packages/claude-host` (`host.mjs`) cannot be located on disk: still reports the
/// resolved `claude` executable path while explaining honestly why a session cannot start.
#[derive(Debug)]
struct MissingClaudeHostAdapter;

fn missing_claude_host_reason() -> String {
    format!(
        "the Claude host script was not found (claude-host/host.mjs), so Claude cannot start. \
         Reinstall Gear Cadre from an official installer, which ships it, or set {HOST_ENV} to \
         the script's path and restart the engine"
    )
}

#[async_trait]
impl AgentAdapter for MissingClaudeHostAdapter {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn vendor(&self) -> Vendor {
        Vendor::Claude
    }

    fn capabilities(&self) -> AdapterCapabilities {
        AdapterCapabilities {
            interactive_approvals: true,
            mode: Some(SessionMode::Sdk),
        }
    }

    fn probe(&self) -> Option<AdapterAvailability> {
        Some(AdapterAvailability::Unavailable {
            reason: missing_claude_host_reason(),
        })
    }

    fn executable(&self) -> Option<Result<String, String>> {
        Some(cadre_adapter::claude::claude_availability(CLAUDE_SPAWN).resolved())
    }

    async fn start(
        &self,
        _opts: SpawnOptions,
    ) -> Result<(Box<dyn AgentSession>, Events), AdapterError> {
        Err(AdapterError::Unavailable(missing_claude_host_reason()))
    }
}

fn node_resolver(node_executable: Option<String>) -> NodeResolver {
    match node_executable {
        Some(path) if !path.is_empty() => {
            let path = PathBuf::from(path);
            Arc::new(move || Ok(path.clone()))
        }
        _ => fallback_node_resolver(),
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let config = WorkerDriverConfig {
        worker: Peer {
            name: "cadre-provider-claude".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        capabilities: WorkerCapabilities {
            interrupt: Capability::supported(),
            respond_permission: Capability::supported(),
            answer_question: Capability::supported(),
            set_model: Capability::supported(),
            set_permission_mode: Capability::supported(),
            session_scoped_approvals: false,
            send_pngs: Capability::supported(),
            set_approvals_bypassed: Capability::supported(),
            set_effort: Capability::supported(),
            steer: Capability::supported(),
            unsteer: Capability::supported(),
            wait_for_exit: Capability::supported(),
            interactive_approvals: Some(true),
            session_mode: Some("sdk".into()),
            ..WorkerCapabilities::none("Claude Agent SDK driver does not support this operation")
        },
        resume_formats: Vec::new(),
    };
    run_worker(config, |node_executable| match discover_host() {
        Some(script) => Arc::new(ClaudeHostAdapter::new(
            script,
            node_resolver(node_executable),
        )),
        None => Arc::new(MissingClaudeHostAdapter),
    })
    .await
}
