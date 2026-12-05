//! Native Rust agent-provider plugin for Claude (`cadre.claude`).
//!
//! Owns the Claude Agent SDK host driver (`claude_host`) and live session helpers (`ambient_mcp`,
//! `subagents`, `usage`, `AskUserQuestion` translation) moved out of `cadre-adapter` so core
//! `cadred` no longer compiles or links them directly.

#![forbid(unsafe_code)]

pub mod claude;
pub mod claude_host;

pub use claude_host::{discover_host, fallback_node_resolver, ClaudeHostAdapter, NodeResolver};
