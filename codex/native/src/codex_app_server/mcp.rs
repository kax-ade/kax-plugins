//! MCP on the codex path: how a per-session server set reaches `codex`, and how what codex says
//! about its servers becomes the `mcp_status` roster.
//!
//! # Configuring servers
//!
//! `thread/start` and `thread/resume` both accept a `config` object of **dotted-path overrides in
//! `config.toml`'s own vocabulary**, layered above the user's `~/.codex/config.toml` for that thread
//! only. So `SpawnArgs.mcpServers` becomes `config.mcp_servers.<name> = {…}`, and codex starts those
//! servers beside whatever the user's own config declares. Measured against `codex-cli 0.149.1`:
//! a `thread/start` carrying two such servers emitted `mcpServer/startupStatus/updated` for both
//! *and* for the user's ambient servers, on the same thread.
//!
//! Two consequences worth stating, both measured:
//!
//! - **Additive, not isolating.** There is no way to *remove* an ambient server for one thread —
//!   overrides deep-merge (`-c 'mcp_servers.x={command="…"}'` against a user's `url` server fails
//!   startup with *"url is not supported for stdio"*, because the `url` key survived the merge). A
//!   name collision between CADRE's server and the user's is therefore the user's keys plus ours,
//!   and if the transports differ the thread does not start. Nothing here tries to detect that: the
//!   error comes back on `thread/start` in the vendor's own words, which is the honest outcome.
//! - **No SSE.** Codex's HTTP transport is streamable HTTP only. An `sse` server is refused at spawn
//!   ([`ConfigError::Sse`]) rather than passed as a `url` and left to fail a handshake nobody can
//!   read.
//!
//! # Reading status
//!
//! Codex reports one server at a time: `mcpServer/startupStatus/updated { name, status, error,
//! failureReason }` as each server moves through `starting → ready | failed | cancelled`. CADRE's
//! event is a *replacement roster*, so [`McpRoster`] folds those notifications into one map and the
//! adapter emits the whole thing after each. `mcpServerStatus/list` then supplies what the
//! notifications do not — tool counts and auth status — once a server is ready.

use std::collections::BTreeMap;

use cadre_protocol::generated::McpServerConfig;
use serde_json::{json, Value};

/// Why a per-session server could not be expressed to codex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// An `sse` server. Codex has no SSE client, and a URL handed to its streamable-HTTP client
    /// would fail the handshake with an error about the wrong thing.
    Sse { name: String },
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sse { name } => write!(
                f,
                "MCP server {name:?} uses SSE, which codex has no transport for — give it as \
                 `http` (streamable HTTP) or `stdio`"
            ),
        }
    }
}

/// The name of the MCP server the CADRE daemon itself serves a session's plugin tools on
/// (`cadred::agent_tools`). Named here, beside the one translation that treats it differently.
pub const CADRE_TOOL_SERVER: &str = "cadre";

/// How long codex waits for one of CADRE's own tools, in seconds.
///
/// Codex's default is 60. A CADRE tool that changes something waits for a person to approve it in
/// CADRE before it runs, and a person reading a prompt is not a 60-second process; a timeout there
/// would report a failure for a call the person then approves into nothing.
pub const CADRE_TOOL_TIMEOUT_SEC: u64 = 900;

/// The `config.mcp_servers` object for a `thread/start`, in `config.toml`'s field names.
///
/// `None` when there is nothing to say, so a thread started with no servers is the byte-identical
/// request that shipped before. Field names are the vendor's (`http_headers`, not `headers`), and
/// `type` is dropped: codex infers the transport from `command` versus `url`.
///
/// **Every tool of a server in `auto_allowed` asks** (`SpawnOptions::auto_allowed_tools`).
/// Codex's own default for an MCP tool is to run it unasked even under `on-request` -- measured on
/// 0.163.0 with the computer-use server, where a cursor move ran with no approval at all -- so the
/// session's permission mode would never reach those calls. With `default_tools_approval_mode =
/// "prompt"` Codex raises `mcpServer/elicitation/request` for them instead, and under
/// `approvalPolicy: never` (no-approval mode) it still raises nothing, so the mode keeps deciding.
/// The calls that only read are answered by the adapter without a prompt rather than marked
/// `approve` here, because whether a call only reads depends on its arguments (`AutoAllow`), and a
/// per-tool approval mode cannot see those.
///
/// **`replaces_vendor_computer_use` turns Codex's own computer use off** for the thread
/// (`features.computer_use`), so a session has one set of screen tools. The feature switch rather
/// than `mcp_servers.cua_repl.enabled = false`: on a machine without that bundled server, the
/// latter is a half-defined server and `thread/start` refuses it ("invalid transport", measured).
pub fn thread_config(
    servers: &BTreeMap<String, McpServerConfig>,
    auto_allowed: &BTreeMap<String, cadre_adapter::AutoAllow>,
    replaces_vendor_computer_use: bool,
) -> Result<Option<Value>, ConfigError> {
    if servers.is_empty() {
        return Ok(None);
    }
    let mut out = serde_json::Map::new();
    for (name, config) in servers {
        let entry = match config {
            McpServerConfig::Stdio(stdio) => {
                let mut entry = json!({ "command": stdio.command });
                if let Some(args) = &stdio.args {
                    entry["args"] = json!(args);
                }
                if let Some(env) = &stdio.env {
                    entry["env"] = json!(env);
                }
                entry
            }
            McpServerConfig::SseHttp(http) => {
                if http.r#type == cadre_protocol::generated::McpServerConfigSseHttpType::Sse {
                    return Err(ConfigError::Sse { name: name.clone() });
                }
                let mut entry = json!({ "url": http.url });
                if let Some(headers) = &http.headers {
                    entry["http_headers"] = json!(headers);
                }
                if name == CADRE_TOOL_SERVER {
                    entry["tool_timeout_sec"] = json!(CADRE_TOOL_TIMEOUT_SEC);
                }
                entry
            }
        };
        let mut entry = entry;
        if auto_allowed.contains_key(name) {
            entry["default_tools_approval_mode"] = json!("prompt");
            // A person reading a prompt is not a 60-second process: see `CADRE_TOOL_TIMEOUT_SEC`.
            entry["tool_timeout_sec"] = json!(CADRE_TOOL_TIMEOUT_SEC);
        }
        out.insert(name.clone(), entry);
    }
    let mut config = json!({ "mcp_servers": Value::Object(out) });
    if replaces_vendor_computer_use {
        config["features"] = json!({ "computer_use": false });
    }
    Ok(Some(config))
}

/// One server as the roster holds it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Row {
    status: &'static str,
    error: Option<String>,
    tools: Option<usize>,
}

/// The fold from codex's per-server notifications to CADRE's whole-roster event.
#[derive(Debug, Default)]
pub struct McpRoster {
    rows: BTreeMap<String, Row>,
}

impl McpRoster {
    /// Apply one `mcpServer/startupStatus/updated`. Returns whether the roster changed — a
    /// malformed notification (no `name`, or a `status` this build has never heard of) changes
    /// nothing and is not worth an event.
    ///
    /// The mapping onto [`cadre_protocol::generated::McpServerStatus`]: `starting → pending`,
    /// `ready → connected`, `cancelled → disabled`, and `failed → failed` unless `failureReason`
    /// is `reauthenticationRequired`, which is what codex says when the fix is a login rather than
    /// a config change — CADRE's `needs-auth`.
    ///
    /// `threadId` is deliberately not consulted. CADRE runs exactly one thread per app-server
    /// process, and the notifications for that thread begin arriving *before* the `thread/start`
    /// answer that would tell us its id — filtering on it would drop the first half of every
    /// roster.
    pub fn apply_startup(&mut self, params: &Value) -> bool {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return false;
        };
        let reauth =
            params.get("failureReason").and_then(Value::as_str) == Some("reauthenticationRequired");
        let status = match params.get("status").and_then(Value::as_str) {
            Some("starting") => "pending",
            Some("ready") => "connected",
            Some("failed") if reauth => "needs-auth",
            Some("failed") => "failed",
            Some("cancelled") => "disabled",
            _ => return false,
        };
        let error = params
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_string);
        let row = self.rows.entry(name.to_string()).or_default();
        // A notification that says what the roster already says is not a change: republishing on
        // it would be noise, and a duplicate `ready` would ask `mcpServerStatus/list` a second
        // time for nothing. (Raised by an independent review.)
        if row.status == status && row.error == error {
            return false;
        }
        // A server that comes back up has no error any more; one that fails keeps the count it
        // advertised while it was up, because the tools are still what it *has*.
        row.status = status;
        row.error = error;
        true
    }

    /// Apply a `mcpServerStatus/list` answer: tool counts for every server it names.
    ///
    /// Only a positive count is a fact: `tools` is an empty map for a server that is still
    /// starting, one that failed, *and* one the user has `enabled = false` — the recorded build
    /// lists a disabled server and never sends a startup notification for it — so `0` would claim
    /// the first has none and the last is running. A server only the list knows is therefore added
    /// only when it advertises tools (it answered `tools/list`, so it is connected), and is
    /// otherwise left out rather than guessed at. Returns whether anything changed.
    pub fn apply_list(&mut self, answer: &Value) -> bool {
        let Some(data) = answer.get("data").and_then(Value::as_array) else {
            return false;
        };
        let mut changed = false;
        for server in data {
            let Some(name) = server.get("name").and_then(Value::as_str) else {
                continue;
            };
            let count = server
                .get("tools")
                .and_then(Value::as_object)
                .map(|t| t.len())
                .unwrap_or(0);
            if count == 0 {
                continue;
            }
            let row = self.rows.entry(name.to_string()).or_insert_with(|| {
                changed = true;
                Row {
                    status: "connected",
                    error: None,
                    tools: None,
                }
            });
            if row.tools != Some(count) {
                row.tools = Some(count);
                changed = true;
            }
        }
        changed
    }

    /// The names whose status is `connected` — the servers worth asking `mcpServerStatus/list` about.
    pub fn is_connected(&self, name: &str) -> bool {
        self.rows
            .get(name)
            .is_some_and(|row| row.status == "connected")
    }

    /// The `mcp_status` payload, with each row stamped `session` if CADRE declared it and `vendor`
    /// otherwise (the user's own `config.toml`). Sorted by name — `BTreeMap` order.
    pub fn snapshot(&self, session_names: &std::collections::BTreeSet<String>) -> Value {
        let servers: Vec<Value> = self
            .rows
            .iter()
            .map(|(name, row)| {
                let mut server = json!({
                    "name": name,
                    "status": row.status,
                    "origin": if session_names.contains(name) { "session" } else { "vendor" },
                });
                if let Some(tools) = row.tools {
                    server["tools"] = json!(tools);
                }
                if let Some(error) = &row.error {
                    server["error"] = json!(error);
                }
                server
            })
            .collect();
        json!({ "servers": servers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn names(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn config(value: Value) -> McpServerConfig {
        serde_json::from_value(value).unwrap()
    }

    /// CADRE's own tool server waits for a person to approve a write in CADRE, so codex is told to
    /// wait for it far longer than its 60-second default. Any other server keeps codex's default.
    #[test]
    fn the_daemons_tool_server_gets_a_timeout_a_person_can_answer_within() {
        let http = |url: &str| config(json!({ "type": "http", "url": url }));
        let servers = BTreeMap::from([
            (CADRE_TOOL_SERVER.to_owned(), http("http://127.0.0.1:1/mcp")),
            ("other".to_owned(), http("http://example.test/mcp")),
        ]);
        let out = thread_config(&servers, &BTreeMap::new(), false)
            .unwrap()
            .unwrap();
        assert_eq!(
            out["mcp_servers"][CADRE_TOOL_SERVER]["tool_timeout_sec"],
            json!(CADRE_TOOL_TIMEOUT_SEC)
        );
        assert!(out["mcp_servers"]["other"]
            .get("tool_timeout_sec")
            .is_none());
    }

    /// A server with an allowlist prompts for every tool -- the adapter answers the read-only calls
    /// -- and the vendor's own computer use is switched off by its feature flag, never by a
    /// half-defined `cua_repl` entry, which a machine without that server refuses outright.
    #[test]
    fn an_allowlisted_server_prompts_and_vendor_computer_use_goes_off() {
        let servers = BTreeMap::from([
            (
                "cua".to_owned(),
                config(json!({ "command": "/a/cua-driver", "args": ["mcp"] })),
            ),
            ("other".to_owned(), config(json!({ "command": "srv" }))),
        ]);
        let allowed = BTreeMap::from([(
            "cua".to_owned(),
            cadre_adapter::AutoAllow {
                tools: vec!["list_apps".to_owned(), "zoom".to_owned()],
                unless_args: vec![],
            },
        )]);
        let out = thread_config(&servers, &allowed, true).unwrap().unwrap();
        assert_eq!(
            out["mcp_servers"]["cua"],
            json!({
                "command": "/a/cua-driver", "args": ["mcp"],
                "default_tools_approval_mode": "prompt",
                "tool_timeout_sec": CADRE_TOOL_TIMEOUT_SEC,
            })
        );
        assert_eq!(
            out["mcp_servers"]["other"],
            json!({ "command": "srv" }),
            "untouched"
        );
        assert_eq!(out["features"], json!({ "computer_use": false }));
        assert!(out["mcp_servers"].get("cua_repl").is_none());

        let plain = thread_config(&servers, &BTreeMap::new(), false)
            .unwrap()
            .unwrap();
        assert!(plain.get("features").is_none());
    }

    /// The field names are codex's own, and `type` does not travel: codex reads the transport off
    /// `command` versus `url`, and an unknown key under `mcp_servers.<name>` is a config error.
    #[test]
    fn the_thread_config_speaks_config_toml() {
        let mut servers = BTreeMap::new();
        servers.insert(
            "weather".to_string(),
            config(json!({ "type": "stdio", "command": "npx", "args": ["-y", "w"], "env": { "K": "v" } })),
        );
        servers.insert(
            "docs".to_string(),
            config(json!({ "type": "http", "url": "https://d/mcp", "headers": { "X-A": "1" } })),
        );
        servers.insert("bare".to_string(), config(json!({ "command": "srv" })));
        assert_eq!(
            thread_config(&servers, &BTreeMap::new(), false).unwrap(),
            Some(json!({ "mcp_servers": {
                "bare": { "command": "srv" },
                "docs": { "url": "https://d/mcp", "http_headers": { "X-A": "1" } },
                "weather": { "command": "npx", "args": ["-y", "w"], "env": { "K": "v" } },
            } })),
        );
        assert_eq!(
            thread_config(&BTreeMap::new(), &BTreeMap::new(), false).unwrap(),
            None,
            "nothing to say, nothing sent"
        );
    }

    #[test]
    fn an_sse_server_is_refused_by_name() {
        let mut servers = BTreeMap::new();
        servers.insert(
            "events".to_string(),
            config(json!({ "type": "sse", "url": "https://e/sse" })),
        );
        let err = thread_config(&servers, &BTreeMap::new(), false).unwrap_err();
        assert_eq!(
            err,
            ConfigError::Sse {
                name: "events".into()
            }
        );
        assert!(err.to_string().contains("events"), "{err}");
    }

    /// The recorded sequence from `codex-cli 0.149.1` for one thread with a user server, a
    /// CADRE stdio server whose binary did not exist, and a CADRE http server nothing listened on.
    #[test]
    fn startup_notifications_fold_into_one_roster() {
        let mut roster = McpRoster::default();
        let ours = names(&["probe_thread", "probe_http"]);
        let starting = |name: &str| json!({ "threadId": "t", "name": name, "status": "starting", "error": null, "failureReason": null });
        assert!(roster.apply_startup(&starting("openaiDeveloperDocs")));
        assert!(roster.apply_startup(&starting("probe_thread")));
        assert!(roster.apply_startup(&starting("probe_http")));
        assert_eq!(
            roster.snapshot(&ours),
            json!({ "servers": [
                { "name": "openaiDeveloperDocs", "status": "pending", "origin": "vendor" },
                { "name": "probe_http", "status": "pending", "origin": "session" },
                { "name": "probe_thread", "status": "pending", "origin": "session" },
            ] }),
        );

        assert!(roster.apply_startup(&json!({
            "name": "probe_thread", "status": "failed",
            "error": "MCP client for `probe_thread` failed to start: MCP startup failed: program not found",
            "failureReason": null,
        })));
        assert!(roster.apply_startup(
            &json!({ "name": "openaiDeveloperDocs", "status": "ready", "error": null })
        ));
        assert!(roster.apply_startup(&json!({ "name": "probe_http", "status": "cancelled" })));
        assert_eq!(
            roster.snapshot(&ours),
            json!({ "servers": [
                { "name": "openaiDeveloperDocs", "status": "connected", "origin": "vendor" },
                { "name": "probe_http", "status": "disabled", "origin": "session" },
                { "name": "probe_thread", "status": "failed", "origin": "session",
                  "error": "MCP client for `probe_thread` failed to start: MCP startup failed: program not found" },
            ] }),
        );
    }

    #[test]
    fn a_reauthentication_failure_is_needs_auth_and_a_recovery_clears_the_error() {
        let mut roster = McpRoster::default();
        assert!(roster.apply_startup(&json!({
            "name": "gh", "status": "failed", "error": "token expired", "failureReason": "reauthenticationRequired",
        })));
        let snap = roster.snapshot(&names(&[]));
        assert_eq!(snap["servers"][0]["status"], json!("needs-auth"));
        assert_eq!(snap["servers"][0]["error"], json!("token expired"));

        assert!(roster.apply_startup(&json!({ "name": "gh", "status": "ready" })));
        let snap = roster.snapshot(&names(&[]));
        assert_eq!(snap["servers"][0]["status"], json!("connected"));
        assert!(
            snap["servers"][0].get("error").is_none(),
            "a server that came back has no error: {snap}"
        );
    }

    /// Nothing the fold cannot read becomes an event: a replacement emitted for a malformed
    /// notification would republish an unchanged roster, and a status this build has never seen
    /// must not be invented into one of the five.
    #[test]
    fn a_notification_the_fold_cannot_read_changes_nothing() {
        let mut roster = McpRoster::default();
        assert!(
            !roster.apply_startup(&json!({ "status": "ready" })),
            "no name"
        );
        assert!(
            !roster.apply_startup(&json!({ "name": "x", "status": "hibernating" })),
            "unknown status"
        );
        assert!(!roster.apply_startup(&json!({ "name": "x" })), "no status");
        assert_eq!(roster.snapshot(&names(&[])), json!({ "servers": [] }));
    }

    /// A duplicate is not a change either: the adapter republishes and asks for the list on every
    /// `true`, so a vendor that repeats `ready` must not cost a roster and a round trip each time.
    #[test]
    fn a_notification_that_repeats_the_roster_changes_nothing() {
        let mut roster = McpRoster::default();
        assert!(roster.apply_startup(&json!({ "name": "x", "status": "ready" })));
        assert!(
            !roster.apply_startup(&json!({ "name": "x", "status": "ready" })),
            "same status"
        );
        assert!(
            !roster.apply_startup(&json!({ "name": "x", "status": "ready", "error": null })),
            "same, null error"
        );
        assert!(
            roster.apply_startup(&json!({ "name": "x", "status": "failed", "error": "boom" })),
            "a real change"
        );
        assert!(
            !roster.apply_startup(&json!({ "name": "x", "status": "failed", "error": "boom" })),
            "same failure"
        );
        assert!(
            roster.apply_startup(&json!({ "name": "x", "status": "failed", "error": "other" })),
            "a new message is a change"
        );
    }

    /// The list is the recorded `mcpServerStatus/list` answer (`detail: toolsAndAuthOnly`), cut to
    /// the fields read. Counts land on servers the notifications named; a server only the list
    /// knows is added as connected when it has tools; `cua_repl` — disabled in the recording's
    /// `config.toml`, listed with `tools: {}`, never reported starting — is left out rather than
    /// shown as running.
    #[test]
    fn the_status_list_supplies_tool_counts() {
        let mut roster = McpRoster::default();
        roster.apply_startup(&json!({ "name": "openaiDeveloperDocs", "status": "ready" }));
        roster.apply_startup(
            &json!({ "name": "probe_thread", "status": "failed", "error": "program not found" }),
        );
        let changed = roster.apply_list(&json!({ "data": [
            { "name": "cua_repl", "authStatus": "unsupported", "tools": {} },
            { "name": "node_repl", "authStatus": "unsupported", "tools": { "a": {}, "b": {}, "c": {}, "d": {} } },
            { "name": "openaiDeveloperDocs", "authStatus": "unsupported", "tools": { "s": {}, "f": {}, "l": {}, "g": {}, "r": {} } },
            { "name": "probe_thread", "authStatus": "unsupported", "tools": {} },
        ] }));
        assert!(changed);
        assert_eq!(
            roster.snapshot(&names(&["probe_thread"])),
            json!({ "servers": [
                { "name": "node_repl", "status": "connected", "origin": "vendor", "tools": 4 },
                { "name": "openaiDeveloperDocs", "status": "connected", "origin": "vendor", "tools": 5 },
                { "name": "probe_thread", "status": "failed", "origin": "session", "error": "program not found" },
            ] }),
        );
        assert!(!roster.apply_list(&json!({ "data": [
            { "name": "openaiDeveloperDocs", "tools": { "s": {}, "f": {}, "l": {}, "g": {}, "r": {} } },
        ] })), "the same answer twice is not a change");
        assert!(
            !roster.apply_list(&json!({ "nope": [] })),
            "no data, no change"
        );
    }
}
