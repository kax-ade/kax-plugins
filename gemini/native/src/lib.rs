//! `cadre-acp` — the Agent Client Protocol client adapter (ACP alignment design, Spec C).
//!
//! CADRE drives an ACP agent over JSON-RPC on stdio and presents it to the daemon as an ordinary
//! [`cadre_adapter::AgentAdapter`], so an ACP session is indistinguishable from a native one at
//! the boundary. CADRE uses Antigravity CLI for the Gemini provider.
//!
//! CADRE launches the installed `agy` executable with the `acp` subcommand. It finds the
//! executable through [`cadre_adapter::path_search::resolve_vendor_command`], the same resolver
//! Codex uses.
//!
//! # Protocol and session ownership
//!
//! **Not a second wire implementation.** The official Apache-2.0 SDK owns the framing, the
//! request/response correlation, the cancellation rules and the method table. Nothing here is
//! copied from it, so §4's provenance procedure does not apply — it is a linked dependency, and
//! the obligation is the ordinary one.
//!
//! **Session resumption.** When `SpawnOptions::args` carries `resumeThreadId` or `resume`, the
//! driver re-enters that conversation via `session/resume` (preferred, without replaying
//! historical updates) or falls back to `session/load` (suppressing replayed transcript updates
//! while preserving `available_commands_update`). Both CADRE-spawned sessions and discovered
//! Antigravity transcripts can be resumed in place.
//!
//! # Where to look
//!
//! - [`interop`] — the `initialize` negotiation-and-failure policy and D5's interoperability
//!   matrix; also what CADRE serves an agent (`fs/*` and `terminal/*`: nothing) and why.
//! - [`failure`] — what a person is told when a call fails: the innermost readable message rather
//!   than the envelope, plus the credential diagnosis CADRE owes instead of a login flow it does
//!   not drive.
//! - [`permission`] — ACP offers *options* and a reply selects an `optionId`; CADRE's model is
//!   `allow`/`deny` × `once`/`session`. This resolves one against the other, per the permission
//!   translation matrix §4.3.
//! - [`executable`] — where `agy` is found, delegating to the shared resolver.
//! - [`normalize`] — v1 `SessionUpdate` → CADRE's normalized event log.
//! - [`adapter`] — the [`cadre_adapter::AgentAdapter`] itself.
//! - `process` — the agent's spawn through `cadre_process`, and its process-group teardown (#1532).
//!
//! # What is verified, and what still is not
//!
//! `crates/cadre-acp/tests/live_acp.rs` runs `initialize`, `session/new`, and teardown against
//! `agy acp`. A separate opt-in case sends a prompt and can use the account's quota.
//! The original nested authentication error in [`failure`] was recorded against the former
//! Gemini CLI 0.55.1 adapter.
//!
//! Still unverified, and named so a reader knows which half is evidence:
//!
//! - **The permission round trip.** `session/request_permission` only arrives when the agent
//!   actually runs a tool, which needs an authenticated agent and a turn. The translation is
//!   tested as a pure function against real option lists ([`permission`]); the *wire* is not.
//! - **A successful turn.** The machine the live run was performed on has no Gemini credentials,
//!   which made the first-run failure path the thing that got measured end to end. Streaming
//!   `agent_message_chunk`s, `tool_call` updates and `usage_update` are normalized from the
//!   schema, not from a captured turn.
//! - **Other ACP agents.** The interoperability matrix in [`interop`] retains the observations
//!   from the original implementation.

#![forbid(unsafe_code)]

pub mod adapter;
pub mod executable;
pub mod failure;
pub mod interop;
pub mod normalize;
pub mod permission;
mod process;

pub use adapter::{GeminiAcpAdapter, GEMINI_ACP_ADAPTER_ID};
pub use failure::{authentication_help, explain, is_cancellation, needs_authentication, readable};
pub use interop::{
    accept_initialize, select_resume_method, AcpPolicy, ResumeMethod, VersionRefusal, SPOKEN,
};
