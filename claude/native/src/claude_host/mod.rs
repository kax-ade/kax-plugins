//! `claude_host` — the Claude driver, over the Node Agent SDK host.
//!
//! This is the replacement for [`crate::claude`], which drove the vendor's control protocol from
//! Rust with the deleted `cadre-claude-sdk`. That crate owned an undocumented, unversioned wire and carried a
//! permanent maintenance tax; this driver owns none of it, because the vendor's own SDK does the
//! speaking
//! (`docs/superpowers/plans/2026-10-02-node-claude-agent-sdk-migration.md`).
//!
//! # The shape
//!
//! ```text
//! cadred ──cadre_plugin_ipc frames──▶ node packages/claude-host ──Agent SDK──▶ the machine's claude
//! ```
//!
//! The host is spawned and framed exactly as a plugin Node service is — the same
//! [`cadre_adapter::jsonrpc::Transport`], the same length-prefixed frames, the same supervised-child
//! lifecycle. What differs per vendor is one enum and a mapping.
//!
//! # What this module deliberately does not do
//!
//! **It does not resolve the `claude` executable**, and it does not resolve Node. Both are injected
//! ([`ClaudeHostAdapter::new`]), because both answers already live one layer up: `cadred` owns
//! `node_runtime.rs`, and `crate::claude::executable` owns the `claude` search, `CADRE_CLAUDE_PATH`
//! and the npm-shim refusal. A driver that re-derived either would be a second answer to a question
//! that must have one — which is the defect that killed the packaged engine once already.
//!
//! **It does not parse a message.** Every SDK message is relayed as `serde_json::Value` and handed
//! to [`crate::claude::normalize::normalize_claude`], the same function the transcript mirror uses.
//! So the normalizer does not change, and a CLI shape this build has never seen passes through and
//! is ignored rather than crashing a host.

pub mod adapter;
pub mod cli_args;
pub mod script;
pub mod session;

pub use adapter::{ClaudeHostAdapter, NodeResolver};
pub use script::{discover_host, fallback_node_resolver, HOST_ENV, NODE_ENV};
pub use session::ClaudeHostSession;

/// **How the `claude` this driver resolves is started**: by the Agent SDK inside the host, with
/// Node's `child_process.spawn` and no shell. Every resolution made on this driver's behalf —
/// the adapter's, and the daemon's report when the host script is missing — goes through this one
/// constant, so it cannot drift back to [`cadre_adapter::path_search::SpawnVia::StdProcess`]: that would
/// hand the SDK npm's `claude.cmd`, which Node refuses with `spawn EINVAL` (#1367).
pub const CLAUDE_SPAWN: cadre_adapter::path_search::SpawnVia =
    cadre_adapter::path_search::SpawnVia::NodeChildProcess;

#[cfg(test)]
mod tests {
    use super::CLAUDE_SPAWN;
    use cadre_adapter::path_search::Platform;

    #[test]
    fn the_host_never_resolves_a_batch_shim_on_windows() {
        assert!(CLAUDE_SPAWN.refuses_path(r"C:\npm\claude.cmd", Platform::Windows));
        assert!(CLAUDE_SPAWN.refuses_path(r"C:\npm\claude.bat", Platform::Windows));
        assert!(!CLAUDE_SPAWN.refuses_path(r"C:\npm\claude.exe", Platform::Windows));
    }
}
