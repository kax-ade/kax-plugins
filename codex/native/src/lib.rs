//! Native Rust agent-provider plugin for Codex (`kax.codex`).
//!
//! Owns the Codex app-server live driver (`codex_app_server`) moved out of `kax-adapter` so core
//! `kaxd` no longer compiles or links it directly.

#![forbid(unsafe_code)]

pub mod codex_app_server;

pub use codex_app_server::CodexAppServerAdapter;
