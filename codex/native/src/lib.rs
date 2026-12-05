//! Native Rust agent-provider plugin for Codex (`cadre.codex`).
//!
//! Owns the Codex app-server live driver (`codex_app_server`) moved out of `cadre-adapter` so core
//! `cadred` no longer compiles or links it directly.

#![forbid(unsafe_code)]

pub mod codex_app_server;

pub use codex_app_server::CodexAppServerAdapter;
