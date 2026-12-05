//! `codex-app-server/normalize.ts` — one app-server `ServerNotification` to normalized events. Pure.

use cadre_protocol::generated::EventKind;
use cadre_protocol::lifecycle::SUBAGENT_ID_KEY;
use serde_json::{json, Value};

use cadre_adapter::plan::{camel_case_status, plan_entries};
use cadre_adapter::types::NormalizedEvent;

#[must_use]
pub fn normalize_app_server_notification(method: &str, params: &Value) -> Vec<NormalizedEvent> {
    match method {
        // Streaming token deltas are dropped; the full message is emitted once on `item/completed`
        // (the GUI renders each event as a separate transcript line).
        "item/agentMessage/delta" => Vec::new(),
        "turn/started" | "thread/started" => {
            vec![NormalizedEvent::new(
                EventKind::Status,
                json!({ "phase": method }),
            )]
        }
        "turn/completed" => vec![NormalizedEvent::new(
            EventKind::Status,
            json!({ "phase": method, "detail": params }),
        )],
        // A turn failure arrives as `error`, below. There is no `turn/failed`: the branch that
        // used to be here was written against codex-cli 0.133 and the notification does not exist
        // at `contract::RECORDED_AGAINST` — `generate-json-schema` emits no mention of the name
        // anywhere. It read `error.message` off the params, which is exactly what `error_text`
        // reads and less than it reads, so nothing it could have shown is lost.
        "error" => {
            vec![NormalizedEvent::new(
                EventKind::Error,
                json!({ "message": error_text(params) }),
            )]
        }
        "item/started" => item_started(params.get("item")),
        "item/completed" => item_completed(params.get("item")),
        // The agent's checklist. Codex has emitted this all along and CADRE dropped it, so a Codex
        // session showed no plan at all while Claude and every ACP agent showed one — the gap was
        // in this match, not on the wire.
        "turn/plan/updated" => turn_plan_updated(params),
        // Dropped for the reason `item/agentMessage/delta` is, and here the reason is stronger. A
        // `plan` event is a **replacement**: a reader takes the entries it is given as the whole
        // plan. A delta that arrived without the base it amends would therefore not read as
        // "nothing changed" but as "the plan is now these two steps", i.e. as the agent having
        // abandoned everything else. `turn/plan/updated` carries the full list, so nothing is lost.
        "item/plan/delta" => Vec::new(),
        // How full the context window is (#1383): the client's long-conversation hint reads it.
        "thread/tokenUsage/updated" => token_usage(params),
        "thread/compacted" => vec![NormalizedEvent::new(
            EventKind::Status,
            json!({"phase":"compacted"}),
        )],
        // A method this build has never seen. Dropped rather than surfaced, matching the
        // TypeScript: the app-server stream carries per-token and per-frame chatter that is not
        // conversation, and a status per unknown method would flood a transcript. The transcript
        // mirror is the channel that reports unknowns, because there a dropped record is content.
        _ => Vec::new(),
    }
}

/// `thread/tokenUsage/updated` → a `usage_update` (#1383).
///
/// `tokenUsage.last` is the most recent model call, whose `totalTokens` is what is in the context
/// now; `total` is the thread's cumulative spend, which is not occupancy and would overstate it many
/// times over. `modelContextWindow` is nullable, and a reading with no window says nothing a reader
/// can compare, so it yields nothing rather than a `size` of zero.
fn token_usage(params: &Value) -> Vec<NormalizedEvent> {
    let usage = params.get("tokenUsage");
    let used = usage
        .and_then(|u| u.pointer("/last/totalTokens"))
        .and_then(Value::as_u64);
    let size = usage
        .and_then(|u| u.get("modelContextWindow"))
        .and_then(Value::as_u64)
        .filter(|size| *size > 0);
    match (used, size) {
        (Some(used), Some(size)) => vec![NormalizedEvent::new(
            EventKind::UsageUpdate,
            json!({ "used": used, "size": size }),
        )],
        _ => Vec::new(),
    }
}

/// `turn/plan/updated` → a `plan` event.
///
/// The payload is `TurnPlanUpdatedNotification`: `plan` is a list of `PlanItemArg`, each `{step,
/// status}`, beside an optional `explanation`. Read off the shipped binary rather than assumed —
/// `struct PlanItemArg with 2 elements`, `struct TurnPlanUpdatedNotification with 4 elements`.
///
/// Every rule about *how* a checklist maps lives in [`cadre_adapter::plan`], shared with the `TodoWrite`
/// path — the two feed one event kind, and two nearly-identical mappings is how they come to
/// disagree, which an independent review caught them already doing.
///
/// What is specific to Codex is only this: the text is under `step`, and the status needs the
/// camelCase → snake_case rename ([`camel_case_status`]).
///
/// **`plan` absent or not an array yields nothing**, never `entries: []` — the protocol defines an
/// empty list as *the plan is now empty*, so coercing a malformed payload into one would tell a
/// reader the agent abandoned its checklist.
///
/// `explanation` is dropped: `PlanData` carries entries and nothing else, and the alternative —
/// widening the protocol for a field one of three providers sends — is the kind of vendor bulge the
/// vocabulary is meant to avoid. It is prose *about* the plan, and the plan is what this is.
fn turn_plan_updated(params: &Value) -> Vec<NormalizedEvent> {
    let Some(plan) = params.get("plan").and_then(Value::as_array) else {
        return Vec::new();
    };
    let Some(entries) = plan_entries(plan, "step", camel_case_status) else {
        return Vec::new();
    };
    vec![NormalizedEvent::new(
        EventKind::Plan,
        json!({ "entries": entries }),
    )]
}

/// The thread a notification is about: `params.threadId` on every thread-scoped notification, and
/// `params.thread.id` on `thread/started`, whose payload is the whole `Thread` and has no
/// `threadId` of its own. `None` for connection-wide notifications (account, config, MCP OAuth).
#[must_use]
pub fn notification_thread<'a>(method: &str, params: &'a Value) -> Option<&'a str> {
    if method == "thread/started" {
        return params.pointer("/thread/id").and_then(Value::as_str);
    }
    params.get("threadId").and_then(Value::as_str)
}

/// A **child** thread's notification: what a sub-agent did, tagged with its thread id.
///
/// The app-server attaches a listener for every thread it loads, sub-agents included, to every
/// connection — so a parent's connection carries each child's `turn/*` and `item/*` too, and
/// before this they were normalized as the parent's own: the child's commands and messages
/// appeared in the parent's transcript as if the parent had run them (#1033). Every event from a
/// child now carries [`SUBAGENT_ID_KEY`], which keeps it out of the parent's transcript and out of
/// the parent's lifecycle (`cadre_protocol::lifecycle`), and names the child for a panel that
/// shows it.
///
/// The child's `thread/started` becomes `status { phase: "subagent_started" }` with what the
/// thread says about itself: the parent it was spawned from, its nickname and role, its depth.
#[must_use]
pub fn normalize_child_notification(
    method: &str,
    params: &Value,
    child: &str,
) -> Vec<NormalizedEvent> {
    let events = if method == "thread/started" {
        vec![NormalizedEvent::new(
            EventKind::Status,
            child_thread_started(params.get("thread").unwrap_or(&Value::Null)),
        )]
    } else {
        normalize_app_server_notification(method, params)
    };
    events
        .into_iter()
        .map(|mut event| {
            if let Some(data) = event.data.as_object_mut() {
                data.insert(SUBAGENT_ID_KEY.into(), json!(child));
            }
            event
        })
        .collect()
}

/// `status { phase: "subagent_started" }` from a child's `Thread`. `parentThreadId` is read from
/// the thread first and from `source.subAgent.thread_spawn` second: the schema documents both and
/// promises neither on every build.
fn child_thread_started(thread: &Value) -> Value {
    let spawn = thread.pointer("/source/subAgent/thread_spawn");
    let from_spawn = |key: &str| spawn.and_then(|s| s.get(key)).filter(|v| !v.is_null());
    let pick = |own: &str, spawned: &str| {
        thread
            .get(own)
            .filter(|v| !v.is_null())
            .or_else(|| from_spawn(spawned))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let mut data = serde_json::Map::new();
    data.insert("phase".into(), json!(SUBAGENT_STARTED_PHASE));
    for (key, value) in [
        ("parentThreadId", pick("parentThreadId", "parent_thread_id")),
        ("nickname", pick("agentNickname", "agent_nickname")),
        ("role", pick("agentRole", "agent_role")),
        ("depth", from_spawn("depth").cloned().unwrap_or(Value::Null)),
        (
            "agentPath",
            from_spawn("agent_path").cloned().unwrap_or(Value::Null),
        ),
    ] {
        if !value.is_null() {
            data.insert(key.into(), value);
        }
    }
    Value::Object(data)
}

/// The `status.phase` a child thread's start is announced under.
pub const SUBAGENT_STARTED_PHASE: &str = "subagent_started";

/// The `status.phase` of a parent's `subAgentActivity` item (multi-agent v2's replacement for
/// `collabAgentToolCall`), tagged with the child it is about.
pub const SUBAGENT_ACTIVITY_PHASE: &str = "subagent_activity";

/// The vendor's `CollabAgentTool` in the snake_case the rollout mirror already records
/// (`spawn_agent`, `close_agent`), so a live row and a mirrored one name the same tool the same way
/// and the client's spawn detection (`SPAWN_TOOLS`) reads both.
fn collab_tool_name(tool: &str) -> String {
    match tool {
        "wait" => "wait_agent".to_string(),
        other => {
            let mut out = String::with_capacity(other.len() + 4);
            for ch in other.chars() {
                if ch.is_ascii_uppercase() {
                    out.push('_');
                    out.push(ch.to_ascii_lowercase());
                } else {
                    out.push(ch);
                }
            }
            out
        }
    }
}

/// A parent's `collabAgentToolCall` as a `tool_call`: the parent *did* call a tool, and a spawn
/// is the row the parent's transcript should show. The child's own work is not here — it arrives
/// on the child's thread, tagged.
fn collab_tool_call(item: &Value) -> NormalizedEvent {
    let tool = item["tool"].as_str().unwrap_or("agent");
    let mut input = serde_json::Map::new();
    for key in ["prompt", "model", "reasoningEffort", "receiverThreadIds"] {
        if let Some(value) = item.get(key).filter(|v| !v.is_null()) {
            input.insert(key.into(), value.clone());
        }
    }
    // `target` is the rollout's spelling for the agent a `close_agent` (and `wait`, `send_input`)
    // addresses, and the one the client's board reads to close a spawn's row. The live item names
    // its receivers in a list instead; the first is the one a single-target call means.
    if let Some(first) = item
        .get("receiverThreadIds")
        .and_then(Value::as_array)
        .and_then(|r| r.first())
    {
        input.insert("target".into(), first.clone());
    }
    if let Some(prompt) = item.get("prompt").filter(|v| !v.is_null()) {
        // The board labels a Codex spawn by its brief's first line, which the rollout calls
        // `message`.
        input.insert("message".into(), prompt.clone());
    }
    NormalizedEvent::new(
        EventKind::ToolCall,
        json!({
            "toolCallId": item.get("id").cloned().unwrap_or(Value::Null),
            "name": collab_tool_name(tool),
            "input": input,
        }),
    )
}

fn collab_tool_result(item: &Value) -> NormalizedEvent {
    let receivers = item.get("receiverThreadIds").cloned().unwrap_or(json!([]));
    let mut data = json!({
        "toolCallId": item.get("id").cloned().unwrap_or(Value::Null),
        "output": {
            "receiverThreadIds": receivers,
            "agentsStates": item.get("agentsStates").cloned().unwrap_or(json!({})),
        },
        "isError": matches!(item["status"].as_str(), Some("failed")),
    });
    // The board joins a spawn to its agent through a top-level `agentId`, the key a Claude
    // hand-back carries. A spawn names exactly one receiver.
    if let Some(first) = receivers.as_array().and_then(|r| r.first()) {
        data["agentId"] = first.clone();
    }
    // A spawn answers as soon as the child exists, and the child runs on: `async` keeps the
    // board's row open until a `close_agent` names it, as it does for Claude's async launch.
    if item["tool"] == "spawnAgent" {
        data["async"] = json!(true);
    }
    NormalizedEvent::new(EventKind::ToolResult, data)
}

/// A parent's `subAgentActivity` item, tagged with the child it describes.
fn sub_agent_activity(item: &Value) -> Vec<NormalizedEvent> {
    let Some(child) = item.get("agentThreadId").and_then(Value::as_str) else {
        return Vec::new();
    };
    vec![NormalizedEvent::new(
        EventKind::Status,
        json!({
            "phase": SUBAGENT_ACTIVITY_PHASE,
            "kind": item.get("kind").cloned().unwrap_or(Value::Null),
            "agentPath": item.get("agentPath").cloned().unwrap_or(Value::Null),
            SUBAGENT_ID_KEY: child,
        }),
    )]
}

fn item_started(item: Option<&Value>) -> Vec<NormalizedEvent> {
    let Some(item) = item.filter(|i| i.is_object()) else {
        return Vec::new();
    };
    match item.get("type").and_then(Value::as_str) {
        Some("collabAgentToolCall") => return vec![collab_tool_call(item)],
        Some("subAgentActivity") => return sub_agent_activity(item),
        Some("reasoning") => {
            return vec![NormalizedEvent::new(
                EventKind::Status,
                json!({ "phase": "thinking_tokens" }),
            )];
        }
        Some("agentMessage") => {
            return vec![NormalizedEvent::new(
                EventKind::Status,
                json!({ "phase": "responding" }),
            )];
        }
        _ => {}
    }
    if item.get("type") == Some(&json!("mcpToolCall")) {
        let (Some(server), Some(tool)) = (item["server"].as_str(), item["tool"].as_str()) else {
            return Vec::new();
        };
        return vec![NormalizedEvent::new(
            EventKind::ToolCall,
            json!({
                "toolCallId": item["id"], "name": format!("mcp__{server}__{tool}"),
                "input": item["arguments"],
            }),
        )];
    }
    if item.get("type") == Some(&json!("fileChange")) {
        // An `apply_patch` the app-server ran, one entry per file: `{ path, kind: { type:
        // add|delete|update, move_path? }, diff }`, where `diff` is the unified diff of an update
        // and the whole content of an add or delete. Carried verbatim as the call's input, under
        // the name the client's diff model keys on.
        return vec![NormalizedEvent::new(
            EventKind::ToolCall,
            json!({
                "toolCallId": item.get("id").cloned().unwrap_or(Value::Null),
                "name": "fileChange",
                "input": { "changes": file_changes(item) },
            }),
        )];
    }
    if item.get("type") == Some(&json!("webSearch")) {
        // The query is what the row names. `action` carries it (and the page an `openPage` opened),
        // so it is the input, exactly as the rollout's `web_search_call` spells it.
        let input = item
            .get("action")
            .filter(|action| action.is_object())
            .cloned()
            .unwrap_or_else(
                || json!({ "query": item.get("query").cloned().unwrap_or(Value::Null) }),
            );
        return vec![NormalizedEvent::new(
            EventKind::ToolCall,
            json!({
                "toolCallId": item.get("id").cloned().unwrap_or(Value::Null),
                "name": "web_search",
                "input": input,
            }),
        )];
    }
    if item.get("type") == Some(&json!("imageView")) {
        return vec![NormalizedEvent::new(
            EventKind::ToolCall,
            json!({
                "toolCallId": item.get("id").cloned().unwrap_or(Value::Null),
                "name": "view_image",
                "input": { "path": item.get("path").cloned().unwrap_or(Value::Null) },
            }),
        )];
    }
    if item.get("type") != Some(&json!("commandExecution")) {
        return Vec::new();
    }
    // `commandActions` is the vendor's own reading of the command — `read` of a path, `search` for
    // a query, `listFiles` — which is what lets the row say "Read a.txt" rather than "Ran cat a.txt",
    // the way a Claude `Read` reads. `cwd` is kept so a relative path in either can be resolved.
    let mut input = json!({ "command": item.get("command").cloned().unwrap_or(Value::Null) });
    if let Some(actions) = item.get("commandActions").filter(|a| a.is_array()) {
        input["commandActions"] = actions.clone();
    }
    if let Some(cwd) = item.get("cwd").and_then(Value::as_str) {
        input["cwd"] = json!(cwd);
    }
    vec![NormalizedEvent::new(
        EventKind::ToolCall,
        json!({
            "toolCallId": item.get("id").cloned().unwrap_or(Value::Null),
            "name": "commandExecution",
            "input": input,
        }),
    )]
}

fn item_completed(item: Option<&Value>) -> Vec<NormalizedEvent> {
    let Some(item) = item.filter(|i| i.is_object()) else {
        return Vec::new();
    };
    match item.get("type").and_then(Value::as_str) {
        Some("collabAgentToolCall") => vec![collab_tool_result(item)],
        // `started` already said the child exists; `completed`/`interrupted` arrive as their own
        // items, so each one is news and none is a repeat.
        Some("subAgentActivity") => sub_agent_activity(item),
        Some("agentMessage") => vec![NormalizedEvent::new(
            EventKind::AssistantText,
            json!({ "text": item.get("text").and_then(Value::as_str).unwrap_or("") }),
        )],
        Some("mcpToolCall") => vec![NormalizedEvent::new(
            EventKind::ToolResult,
            json!({
                "toolCallId": item["id"],
                "output": if item["error"].is_null() { &item["result"] } else { &item["error"] },
                "isError": item["status"] == "failed" || !item["error"].is_null(),
            }),
        )],
        Some("commandExecution") => {
            let mut data = json!({
                "toolCallId": item.get("id").cloned().unwrap_or(Value::Null),
                "output": item.get("aggregatedOutput").and_then(Value::as_str).unwrap_or(""),
                // Derived from the exit code when there is one — which is what makes this
                // normalizer's `isError` real, unlike the rollout mirror's, where the record does
                // not carry one.
                "isError": item.get("exitCode").and_then(Value::as_i64).is_some_and(|c| c != 0),
            });
            // The exit code and the vendor's own duration, forwarded as they are so the tool row
            // can say "Exit code 2" and "4.2s" (#1029). Both are nullable on the wire, and an absent
            // one is left out rather than sent as `null`: the client treats a missing field as
            // unknown, which is what it is.
            if let Some(code) = item.get("exitCode").and_then(Value::as_i64) {
                data["exitCode"] = json!(code);
            }
            if let Some(ms) = item
                .get("durationMs")
                .and_then(Value::as_i64)
                .filter(|ms| *ms >= 0)
            {
                data["durationMs"] = json!(ms);
            }
            vec![NormalizedEvent::new(EventKind::ToolResult, data)]
        }
        Some("fileChange") => {
            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
            vec![NormalizedEvent::new(
                EventKind::ToolResult,
                json!({
                    "toolCallId": item.get("id").cloned().unwrap_or(Value::Null),
                    "output": status,
                    "isError": matches!(status, "failed" | "declined"),
                    // The completed item's changes are the ones that were applied, which can
                    // differ from what the started item announced.
                    "changes": file_changes(item),
                }),
            )]
        }
        // A reasoning **summary**, as the same `thinking` status the Claude normalizer and the
        // rollout mirror produce, so the client folds it into the thinking block and shows its
        // latest line in the tool group's header (#1029). This driver used to drop reasoning items
        // entirely, so a Codex session CADRE launched showed no thinking at all while a mirrored
        // one did.
        //
        // `summary` only, never `content`: `content` is the raw reasoning text, which Codex itself
        // does not show a user, and the summary is the part written to be read. An item with no
        // summary — the model was not asked for one, or the reasoning is encrypted — yields nothing.
        Some("reasoning") => {
            let text = item
                .get("summary")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n\n")
                })
                .unwrap_or_default();
            vec![NormalizedEvent::new(
                EventKind::Status,
                json!({ "phase": "thinking", "detail": text, "completed": true }),
            )]
        }
        // A search or an image view ends the call `item/started` drew. Neither carries an output
        // worth a block, so the result is empty; what matters is that the row stops spinning.
        Some("webSearch" | "imageView") => vec![NormalizedEvent::new(
            EventKind::ToolResult,
            json!({
                "toolCallId": item.get("id").cloned().unwrap_or(Value::Null),
                "output": "",
                "isError": false,
            }),
        )],
        _ => Vec::new(),
    }
}

/// A `fileChange` item's `changes`, or none when the vendor sent something that is not a list.
fn file_changes(item: &Value) -> Value {
    item.get("changes")
        .filter(|changes| changes.is_array())
        .cloned()
        .unwrap_or_else(|| json!([]))
}

/// What a person should read when an `error` notification arrives.
///
/// `ErrorNotification` has **no top-level `message`** — the text lives in the `TurnError` under
/// `error`, whose only required member is `message` — so reading `params.message` fell through to
/// stringifying the whole frame and put a JSON blob where the error text belongs.
///
/// Three fields carry information and only two of them are for a human:
///
/// - `error.message` is the vendor's own sentence, and is what this returns.
/// - `error.additionalDetails` is an optional second string, and is appended when set. It is the
///   only place the *particular* failure appears — `message` is the category — so dropping it
///   would throw away the half a reader needs to act.
/// - `error.codexErrorInfo` is deliberately **not** shown. It is a machine classification
///   (`usageLimitExceeded`, or `{"httpConnectionFailed":{"httpStatusCode":502}}`), it restates in
///   camel case what `message` says in prose, and rendering its object variants into a transcript
///   line would be this very defect in miniature.
///
/// `willRetry` is required and is not a detail: "the turn failed" asks the user to do something and
/// "the turn failed, and Codex is trying again" asks them to wait. It is marked on the text rather
/// than added as a sibling field because the transcript renders `message` and nothing else, so a
/// structured flag would be information no one ever sees.
///
/// # The fallback, and why it is *only* a fallback
///
/// A wall of JSON beats losing the error entirely, so an unreadable payload still reaches the user
/// — as the narrowest thing that was still recognisable, and **undecorated**. Two rules make that
/// honest rather than a hedge:
///
/// - No `error` member at all is a frame this build has never seen, and the whole frame is printed.
///   It is deliberately *not* retried as `params.message`: that is the off-schema path this fix
///   exists to remove, and fishing at it here would leave the read alive where `CONTRACT` can no
///   longer see it.
/// - Neither string readable under `error` prints the `TurnError`, and nothing is appended to it.
///   Appending would duplicate the `additionalDetails` the JSON already shows and stop the result
///   being readable as JSON, which is the one thing the fallback is for.
fn error_text(params: &Value) -> String {
    let Some(error) = params.get("error") else {
        return params.to_string();
    };
    let string = |key| {
        error
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    };
    let mut text = match (string("message"), string("additionalDetails")) {
        ("", "") => return error.to_string(),
        (message, "") => message.to_string(),
        // A vendor that set only the detail still said something. An empty `message` is
        // schema-legal, and `": …"` is a transcript line that opens with punctuation.
        ("", details) => details.to_string(),
        (message, details) => format!("{message}: {details}"),
    };
    if params.get("willRetry").and_then(Value::as_bool) == Some(true) {
        text.push_str(" (retrying)");
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn token_usage_reports_the_last_calls_occupancy_against_the_window() {
        let params = json!({ "threadId": "t", "turnId": "u", "tokenUsage": {
            "last": { "totalTokens": 41000, "inputTokens": 40000, "cachedInputTokens": 0,
                      "outputTokens": 1000, "reasoningOutputTokens": 0 },
            "total": { "totalTokens": 900000, "inputTokens": 1, "cachedInputTokens": 0,
                       "outputTokens": 1, "reasoningOutputTokens": 0 },
            "modelContextWindow": 272000 } });
        let events = normalize_app_server_notification("thread/tokenUsage/updated", &params);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::UsageUpdate);
        assert_eq!(events[0].data, json!({ "used": 41000, "size": 272000 }));

        let mut no_window = params.clone();
        no_window["tokenUsage"]["modelContextWindow"] = Value::Null;
        assert!(
            normalize_app_server_notification("thread/tokenUsage/updated", &no_window).is_empty()
        );
    }

    use super::*;

    #[test]
    fn issue_646_mcp_calls_keep_their_identity_input_and_terminal_result() {
        let item = json!({ "type": "mcpToolCall", "id": "mcp-1", "server": "cua_repl",
            "tool": "js", "arguments": { "code": "await cua.getApp('game')" }, "status": "inProgress" });
        let started = normalize_app_server_notification("item/started", &json!({ "item": item }));
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].kind, EventKind::ToolCall);
        assert_eq!(
            started[0].data,
            json!({ "toolCallId": "mcp-1", "name": "mcp__cua_repl__js",
            "input": { "code": "await cua.getApp('game')" } })
        );
        for failed in [false, true] {
            let mut done = item.clone();
            done["status"] = json!(if failed { "failed" } else { "completed" });
            done["result"] = if failed {
                Value::Null
            } else {
                json!({ "content": [{"type": "text", "text": "game window"}] })
            };
            done["error"] = if failed {
                json!({"message": "CUA unavailable"})
            } else {
                Value::Null
            };
            let result =
                normalize_app_server_notification("item/completed", &json!({ "item": done }));
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].kind, EventKind::ToolResult);
            assert_eq!(result[0].data["toolCallId"], "mcp-1");
            assert_eq!(result[0].data["isError"], failed);
            assert!(result[0].data["output"].to_string().contains(if failed {
                "CUA unavailable"
            } else {
                "game window"
            }));
        }
    }

    /// The app-server's own `apply_patch` used to be dropped whole, so a Codex session CADRE
    /// spawned had no record of which files it edited. It is now a call and a result.
    #[test]
    fn a_file_change_item_is_a_tool_call_with_its_changes_and_a_result_with_its_status() {
        let changes = json!([
            { "path": "/p/a.rs", "kind": { "type": "update", "move_path": null },
              "diff": "@@ -1 +1 @@\n-a\n+b\n" },
            { "path": "/p/new.rs", "kind": { "type": "add" }, "diff": "fn main() {}\n" },
        ]);
        let item = json!({ "type": "fileChange", "id": "fc-1", "status": "inProgress", "changes": changes });
        let started = normalize_app_server_notification("item/started", &json!({ "item": item }));
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].kind, EventKind::ToolCall);
        assert_eq!(
            started[0].data,
            json!({ "toolCallId": "fc-1", "name": "fileChange", "input": { "changes": changes } })
        );
        for (status, is_error) in [("completed", false), ("failed", true), ("declined", true)] {
            let mut done = item.clone();
            done["status"] = json!(status);
            let result =
                normalize_app_server_notification("item/completed", &json!({ "item": done }));
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].kind, EventKind::ToolResult);
            assert_eq!(
                result[0].data,
                json!({ "toolCallId": "fc-1", "output": status, "isError": is_error, "changes": changes })
            );
        }
    }

    #[test]
    fn token_deltas_are_dropped_and_the_whole_message_arrives_once() {
        assert!(normalize_app_server_notification(
            "item/agentMessage/delta",
            &json!({ "delta": "he" })
        )
        .is_empty());
        let done = normalize_app_server_notification(
            "item/completed",
            &json!({ "item": { "type": "agentMessage", "text": "hello" } }),
        );
        assert_eq!(done[0].kind, EventKind::AssistantText);
        assert_eq!(done[0].data["text"], json!("hello"));
    }

    #[test]
    fn a_command_execution_pairs_a_call_with_a_result_on_the_same_id() {
        // The pairing is the whole value of the id: a result whose call id does not match is a
        // result the client cannot attach to anything.
        let started = normalize_app_server_notification(
            "item/started",
            &json!({ "item": { "type": "commandExecution", "id": "c1", "command": "ls" } }),
        );
        assert_eq!(started[0].data["toolCallId"], json!("c1"));
        let completed = normalize_app_server_notification(
            "item/completed",
            &json!({ "item": { "type": "commandExecution", "id": "c1", "aggregatedOutput": "a\nb", "exitCode": 0 } }),
        );
        assert_eq!(completed[0].data["toolCallId"], json!("c1"));
        assert_eq!(completed[0].data["isError"], json!(false));
    }

    #[test]
    fn a_command_result_carries_its_exit_code_and_duration_when_the_vendor_sent_them() {
        let events = normalize_app_server_notification(
            "item/completed",
            &json!({ "item": { "type": "commandExecution", "id": "c1", "aggregatedOutput": "boom", "exitCode": 2, "durationMs": 4200 } }),
        );
        assert_eq!(events[0].data["exitCode"], json!(2));
        assert_eq!(events[0].data["durationMs"], json!(4200));
        let bare = normalize_app_server_notification(
            "item/completed",
            &json!({ "item": { "type": "commandExecution", "id": "c1", "exitCode": null, "durationMs": null } }),
        );
        // Absent rather than `null`: the client reads a missing field as unknown.
        assert!(bare[0].data.get("exitCode").is_none());
        assert!(bare[0].data.get("durationMs").is_none());
    }

    #[test]
    fn a_command_keeps_the_vendors_own_reading_of_it_and_where_it_ran() {
        // Recorded off `codex app-server` 0.162.1 on 2026-10-13: `cat a.txt` is a read of a path.
        // That parse is what lets the row say "Read a.txt" as a Claude `Read` does.
        let actions = json!([{ "type": "read", "command": "cat a.txt", "name": "a.txt", "path": "/tmp/p/a.txt" }]);
        let started = normalize_app_server_notification(
            "item/started",
            &json!({ "item": {
                "type": "commandExecution", "id": "exec-1", "command": "/bin/zsh -lc 'cat a.txt'",
                "cwd": "/tmp/p", "commandActions": actions, "status": "inProgress",
            } }),
        );
        assert_eq!(
            started[0].data["input"],
            json!({ "command": "/bin/zsh -lc 'cat a.txt'", "commandActions": actions, "cwd": "/tmp/p" })
        );
    }

    #[test]
    fn a_web_search_and_an_image_view_are_drawn_rather_than_dropped() {
        let action =
            json!({ "type": "search", "query": "rust stable", "queries": ["rust stable"] });
        let started = normalize_app_server_notification(
            "item/started",
            &json!({ "item": { "type": "webSearch", "id": "ws_1", "query": "rust stable", "action": action } }),
        );
        assert_eq!(
            started[0].data,
            json!({ "toolCallId": "ws_1", "name": "web_search", "input": action })
        );
        let done = normalize_app_server_notification(
            "item/completed",
            &json!({ "item": { "type": "webSearch", "id": "ws_1", "query": "rust stable", "action": action } }),
        );
        assert_eq!(done[0].kind, EventKind::ToolResult);
        assert_eq!(done[0].data["toolCallId"], json!("ws_1"));

        let viewed = normalize_app_server_notification(
            "item/started",
            &json!({ "item": { "type": "imageView", "id": "iv_1", "path": "/tmp/shot.png" } }),
        );
        assert_eq!(
            viewed[0].data,
            json!({ "toolCallId": "iv_1", "name": "view_image", "input": { "path": "/tmp/shot.png" } })
        );
        let ended = normalize_app_server_notification(
            "item/completed",
            &json!({ "item": { "type": "imageView", "id": "iv_1", "path": "/tmp/shot.png" } }),
        );
        assert_eq!(ended[0].data["toolCallId"], json!("iv_1"));
    }

    #[test]
    fn a_reasoning_summary_becomes_a_thinking_status_and_the_raw_content_does_not() {
        let events = normalize_app_server_notification(
            "item/completed",
            &json!({ "item": {
                "type": "reasoning", "id": "r1",
                "summary": ["**Locating the runtime**", "  ", "Then retry."],
                "content": ["private chain of thought"],
            } }),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::Status);
        assert_eq!(events[0].data["phase"], json!("thinking"));
        assert_eq!(
            events[0].data["detail"],
            json!("**Locating the runtime**\n\nThen retry.")
        );
        assert!(!events[0]
            .data
            .to_string()
            .contains("private chain of thought"));
    }

    #[test]
    fn reasoning_and_reply_start_emit_live_phases() {
        for (item, phase) in [
            ("reasoning", "thinking_tokens"),
            ("agentMessage", "responding"),
        ] {
            let events =
                normalize_app_server_notification("item/started", &json!({"item": {"type": item}}));
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].data["phase"], json!(phase));
        }
    }

    #[test]
    fn reasoning_with_no_summary_still_emits_a_completion() {
        for item in [
            json!({ "type": "reasoning", "id": "r1" }),
            json!({ "type": "reasoning", "id": "r1", "summary": [], "content": ["raw"] }),
            json!({ "type": "reasoning", "id": "r1", "summary": ["   "] }),
        ] {
            let events =
                normalize_app_server_notification("item/completed", &json!({ "item": item }));
            assert_eq!(events.len(), 1);
            assert_eq!(
                events[0].data,
                json!({"phase": "thinking", "detail": "", "completed": true})
            );
        }
    }

    #[test]
    fn a_non_zero_exit_code_makes_the_result_an_error_and_a_missing_one_does_not() {
        let failed = normalize_app_server_notification(
            "item/completed",
            &json!({ "item": { "type": "commandExecution", "id": "c1", "exitCode": 2 } }),
        );
        assert_eq!(failed[0].data["isError"], json!(true));
        let unknown = normalize_app_server_notification(
            "item/completed",
            &json!({ "item": { "type": "commandExecution", "id": "c1" } }),
        );
        assert_eq!(unknown[0].data["isError"], json!(false));
    }

    /// One real `ErrorNotification` at the recorded build: the text lives in `error.message`, and
    /// there is no top-level `message` at all.
    fn error_notification(message: &str, will_retry: bool) -> Value {
        json!({
            "error": { "message": message, "codexErrorInfo": "serverOverloaded" },
            "threadId": "t-1",
            "turnId": "turn-1",
            "willRetry": will_retry,
        })
    }

    #[test]
    fn an_error_notification_shows_the_vendors_text_and_not_a_json_blob() {
        let frame = error_notification("model overloaded", false);
        let events = normalize_app_server_notification("error", &frame);
        assert_eq!(events[0].kind, EventKind::Error);
        assert_eq!(events[0].data["message"], json!("model overloaded"));
    }

    #[test]
    fn a_retry_is_told_apart_from_a_failure_the_user_has_to_act_on() {
        // `willRetry` is required on every `ErrorNotification`, and "failed" and "failed, retrying"
        // ask different things of the person reading the transcript.
        let frame = error_notification("model overloaded", true);
        let retrying = normalize_app_server_notification("error", &frame);
        assert_eq!(
            retrying[0].data["message"],
            json!("model overloaded (retrying)")
        );
    }

    #[test]
    fn the_vendors_extra_detail_reaches_the_user_when_there_is_any() {
        let events = normalize_app_server_notification(
            "error",
            &json!({
                "error": { "message": "request failed", "additionalDetails": "HTTP 502" },
                "threadId": "t-1", "turnId": "turn-1", "willRetry": false,
            }),
        );
        assert_eq!(events[0].data["message"], json!("request failed: HTTP 502"));
    }

    #[test]
    fn a_shape_this_build_does_not_know_still_reaches_the_user_as_json() {
        // The fallback stays: a wall of JSON beats losing the error entirely. It just stops being
        // the normal path.
        let events =
            normalize_app_server_notification("error", &json!({ "somethingNew": "surprise" }));
        assert_eq!(events[0].kind, EventKind::Error);
        assert_eq!(
            events[0].data["message"],
            json!(r#"{"somethingNew":"surprise"}"#)
        );
    }

    #[test]
    fn an_unreadable_error_prints_as_json_and_is_not_decorated() {
        // The half the previous test cannot reach: a well-formed envelope around a `TurnError` this
        // build cannot read. The JSON has to survive as JSON — appending `(retrying)` to it would
        // repeat what the blob already says and stop it parsing.
        let events = normalize_app_server_notification(
            "error",
            &json!({
                "error": { "codexErrorInfo": { "httpConnectionFailed": {} } },
                "threadId": "t-1", "turnId": "turn-1", "willRetry": true,
            }),
        );
        let message = events[0].data["message"].as_str().expect("text");
        assert_eq!(message, r#"{"codexErrorInfo":{"httpConnectionFailed":{}}}"#);
        assert!(
            serde_json::from_str::<Value>(message).is_ok(),
            "the fallback must stay JSON"
        );
    }

    #[test]
    fn a_message_the_vendor_left_empty_does_not_become_a_line_of_punctuation() {
        // `message` is required but may be the empty string, and `": HTTP 502"` or a bare
        // `" (retrying)"` is a transcript line that says nothing.
        let events = normalize_app_server_notification(
            "error",
            &json!({
                "error": { "message": "", "additionalDetails": "HTTP 502" },
                "threadId": "t-1", "turnId": "turn-1", "willRetry": false,
            }),
        );
        assert_eq!(events[0].data["message"], json!("HTTP 502"));
    }

    /// The gap this closed: a Codex session used to show no checklist at all.
    #[test]
    fn a_plan_update_becomes_a_plan_event() {
        let events = normalize_app_server_notification(
            "turn/plan/updated",
            &json!({
                "threadId": "t-1",
                "turnId": "turn-1",
                "explanation": "narrowing the search",
                "plan": [
                    { "step": "read the normalizer", "status": "completed" },
                    // The vendor's camelCase spelling, which is what the schema says arrives.
                    { "step": "wire the notification", "status": "inProgress" },
                    { "step": "test it", "status": "pending" },
                ],
            }),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::Plan);
        assert_eq!(
            events[0].data,
            json!({ "entries": [
                { "content": "read the normalizer", "priority": "medium", "status": "completed" },
                { "content": "wire the notification", "priority": "medium", "status": "in_progress" },
                { "content": "test it", "priority": "medium", "status": "pending" },
            ] })
        );
    }

    /// An empty `plan` is a *cleared* plan and must survive as one — `PlanData` defines it that way.
    #[test]
    fn an_empty_plan_is_a_cleared_plan_and_not_a_dropped_event() {
        let events = normalize_app_server_notification("turn/plan/updated", &json!({ "plan": [] }));
        assert_eq!(
            events.len(),
            1,
            "an empty list means the plan is now empty; it is not nothing"
        );
        assert_eq!(events[0].data, json!({ "entries": [] }));
    }

    /// A malformed payload is **not** a cleared plan, which is the distinction the guard exists for:
    /// emitting `entries: []` here would tell a reader the agent abandoned a checklist it still holds.
    #[test]
    fn a_plan_whose_items_are_unreadable_leaves_the_last_good_one_standing() {
        assert!(
            normalize_app_server_notification("turn/plan/updated", &json!({ "plan": [1, 2] }))
                .is_empty()
        );
        assert!(
            normalize_app_server_notification("turn/plan/updated", &json!({ "plan": "soon" }))
                .is_empty()
        );
        assert!(normalize_app_server_notification("turn/plan/updated", &json!({})).is_empty());
    }

    /// **One bad step among good ones rejects the whole list**, and this is the case an independent
    /// review found missing — the tests above only covered a list where *every* item was unreadable.
    ///
    /// Emitting the readable two would not lose the third: a `plan` is a replacement, so it would
    /// publish a two-step plan and a reader would show the agent as having dropped a step it is still
    /// working on. `cadre_adapter::plan` owns the rule; this asserts the Codex path reaches it.
    #[test]
    fn one_unreadable_step_rejects_the_whole_plan_rather_than_shortening_it() {
        let events = normalize_app_server_notification(
            "turn/plan/updated",
            &json!({ "plan": [
                { "step": "first", "status": "completed" },
                { "status": "pending" },
                { "step": "third", "status": "pending" },
            ] }),
        );
        assert!(
            events.is_empty(),
            "a partly-unreadable plan must publish nothing, not a shorter plan: {events:?}"
        );
    }

    /// **The rename, on its own.** `TurnPlanStepStatus` is camelCase and `PlanEntryStatus` is ACP's
    /// snake_case, so a passthrough would put `inProgress` into an open enum where it renders as
    /// nothing — a running step drawn as *not started*, silently. The first version of this
    /// normalizer matched `in_progress` and had exactly that bug; the schema is what caught it.
    #[test]
    fn the_vendors_camel_case_in_progress_is_renamed_not_passed_through() {
        let events = normalize_app_server_notification(
            "turn/plan/updated",
            &json!({ "plan": [{ "step": "s", "status": "inProgress" }] }),
        );
        assert_eq!(
            events[0].data,
            json!({ "entries": [{ "content": "s", "priority": "medium", "status": "in_progress" }] })
        );
        // And the snake_case spelling is *not* accepted, because the vendor never sends it —
        // accepting both would hide a future rename behind a fallback that still looks correct.
        let snake = normalize_app_server_notification(
            "turn/plan/updated",
            &json!({ "plan": [{ "step": "s", "status": "in_progress" }] }),
        );
        assert_eq!(
            snake[0].data,
            json!({ "entries": [{ "content": "s", "priority": "medium", "status": "pending" }] })
        );
    }

    /// An unrecognised status draws as `pending` rather than riding the open enum to a client that
    /// has no glyph for it.
    #[test]
    fn an_unknown_step_status_degrades_to_pending() {
        let events = normalize_app_server_notification(
            "turn/plan/updated",
            &json!({ "plan": [{ "step": "s", "status": "deferred_until_tuesday" }] }),
        );
        assert_eq!(
            events[0].data,
            json!({ "entries": [{ "content": "s", "priority": "medium", "status": "pending" }] })
        );
    }

    /// A delta without its base would read as *the plan is now only this*, so it is dropped and the
    /// full list on `turn/plan/updated` is the only thing that moves the board.
    #[test]
    fn a_plan_delta_is_dropped() {
        assert!(normalize_app_server_notification(
            "item/plan/delta",
            &json!({ "delta": "read the" })
        )
        .is_empty());
    }

    #[test]
    fn an_unknown_method_produces_nothing() {
        assert!(normalize_app_server_notification("some/new/method", &json!({})).is_empty());
        // Including the one this normalizer used to handle. `turn/failed` was 0.133's name for a
        // failed turn and is not in the 0.147 schema at all, so it is now unknown like any other
        // name the vendor never sends — and re-adding the branch would be caught by
        // `every_namespaced_method_the_driver_mentions_is_in_the_contract`, not by this line.
        assert!(normalize_app_server_notification(
            "turn/failed",
            &json!({ "error": { "message": "rate limited" } })
        )
        .is_empty());
    }
}
