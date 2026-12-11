//! Native Rust agent-provider plugin worker executable for Codex (`kax.codex`).

use std::sync::Arc;

use kax_provider_codex::CodexAppServerAdapter;
use kax_provider_ipc::protocol::{Capability, Peer, WorkerCapabilities};
use kax_provider_worker::{run_worker, WorkerDriverConfig};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let config = WorkerDriverConfig {
        worker: Peer {
            name: "kax-provider-codex".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        capabilities: WorkerCapabilities {
            interrupt: Capability::supported(),
            respond_permission: Capability::supported(),
            set_permission_mode: Capability::supported(),
            session_scoped_approvals: true,
            set_approvals_bypassed: Capability::supported(),
            set_effort: Capability::supported(),
            steer: Capability::supported(),
            compact: Capability::supported(),
            read_quota: Capability::supported(),
            refresh_mcp: Capability::supported(),
            stop_subagent: Capability::supported(),
            stop_all_subagents: Capability::supported(),
            send_subagent_input: Capability::supported(),
            wait_for_exit: Capability::supported(),
            interactive_approvals: Some(true),
            session_mode: Some("sdk".into()),
            ..WorkerCapabilities::none("Codex app-server driver does not support this operation")
        },
        resume_formats: Vec::new(),
    };
    run_worker(config, |_node| Arc::new(CodexAppServerAdapter::new())).await
}
