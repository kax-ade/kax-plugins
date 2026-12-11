//! Native Rust agent-provider plugin worker for Antigravity / Gemini (`kax.gemini`).
//!
//! Speaks `kax-provider-ipc` on stdin/stdout (plus `--probe-json` for fast availability probes)
//! and wraps [`kax_acp::GeminiAcpAdapter`].

use std::sync::Arc;

use kax_acp::GeminiAcpAdapter;
use kax_provider_ipc::protocol::{Capability, Peer, WorkerCapabilities};
use kax_provider_worker::{run_worker, WorkerDriverConfig};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let config = WorkerDriverConfig {
        worker: Peer {
            name: "kax-provider-gemini".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        capabilities: WorkerCapabilities {
            interrupt: Capability::supported(),
            respond_permission: Capability::supported(),
            set_model: Capability::supported(),
            interactive_approvals: Some(true),
            session_mode: Some("acp".into()),
            ..WorkerCapabilities::none("Antigravity ACP driver does not support this operation")
        },
        resume_formats: Vec::new(),
    };
    run_worker(config, |_node| Arc::new(GeminiAcpAdapter::new())).await
}
