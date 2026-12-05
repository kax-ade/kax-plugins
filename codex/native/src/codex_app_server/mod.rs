//! `codex-app-server/` — JSON-RPC over the `codex app-server` stdio, and **the default codex
//! driver**.
//!
//! `DEFAULT_ADAPTER_BY_VENDOR` maps `codex` to this adapter, so an unpinned
//! `session.spawn --vendor codex` lands here. That is why it was ported and `codex-sdk` was not:
//! this is the path a user actually gets — and since `codex-sdk`'s retirement (issue #147) it is
//! the *only* codex path, so a `codex` binary this adapter cannot resolve is one no driver can.
//!
//! # What it is honest about
//!
//! The method literals were confirmed against `codex app-server generate-ts` (codex 0.133.0), by
//! inspecting the generated `ServerRequest` union, and the reply dialects were **live-validated**
//! against `codex-cli 0.133` — see [`adapter::CodexAppServerSession::respond_permission`] for the
//! two of them and why sending the wrong one is a hard rejection rather than a fallback.
//!
//! Nothing here validates the notification payloads it normalizes: [`normalize`] reads the fields it
//! knows and produces nothing for a shape it does not, exactly as the TypeScript does. A vendor that
//! renames `item/completed` makes a mirror go quiet; it does not make the session fail. That is a
//! deliberate choice on a stream whose schema is not versioned, and it is the same one
//! [`cadre_adapter::claude::wire`]'s "Parsing posture" section argues for at greater length.

pub mod adapter;
pub mod contract;
pub mod mcp;
pub mod normalize;
pub mod policy;
pub mod subagents;

pub use adapter::CodexAppServerAdapter;
pub use contract::{Finding, FindingCode, MethodSpec, CONTRACT, KNOWN_DIVERGENCES};
pub use normalize::normalize_app_server_notification;

/*
  `client` and `protocol` moved to [`cadre_adapter::jsonrpc`] when the Claude host needed the same
  correlation layer (migration plan Task 4). They are re-exported here rather than removed so the
  Codex module keeps its own surface and its callers do not have to know where the generic half
  lives — the move was about ownership, not about changing what this module offers.
*/
pub use cadre_adapter::jsonrpc::{
    is_approval_method, JsonRpcClient, JsonRpcMessage, Transport, APPROVAL_METHODS,
};
