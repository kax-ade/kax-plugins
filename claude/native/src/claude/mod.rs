//! Live Claude driver helpers (ambient MCP discovery, subagent tracking, context usage,
//! `AskUserQuestion` translation).

pub mod ambient_mcp;
pub mod subagents;
pub mod support;
pub mod usage;

pub use ambient_mcp::{ambient_mcp_servers, AmbientMcp, ClaudeHome};
pub use cadre_adapter::claude::{
    claude_availability, executable, normalize, resolve_claude_executable, wire, CLAUDE_PATH_ENV,
};
