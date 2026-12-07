//! Codex's sub-agents as `subagent` events, from the child threads' own notifications and the
//! parent's `collabAgentToolCall` items.
//!
//! A Codex sub-agent is a real thread. What CADRE learns about it arrives in two places and has to
//! be joined: the **child's** own stream (`thread/started` with its nickname, role and depth,
//! `turn/*`, `item/*`, `thread/tokenUsage/updated`, `thread/closed`) and the **parent's**
//! `collabAgentToolCall` item, which is the only place the brief and the spawning call are named,
//! and whose `agentsStates` is the parent's view of each child's status. The router in
//! `adapter.rs` sends each notification to the matching half; this keeps one
//! `cadre_protocol::generated::SubagentData` per child and emits it whole whenever it changes.
//!
//! It also knows each child's **active turn**, which is what makes a per-agent Stop possible here:
//! `turn/interrupt` on a child's thread is always accepted by the app-server (the direct-input
//! check that v2 applies to `turn/start` is skipped for an interrupt), so `canStop` is true exactly
//! while the child has a turn to interrupt. There is no background move for Codex: a spawn already
//! returns without waiting for the child.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use cadre_protocol::generated::{EventKind, SubagentData, SubagentStatus};
use cadre_protocol::lifecycle::truncate_subagent_prompt;
use serde_json::Value;

use cadre_adapter::types::NormalizedEvent;

#[derive(Debug)]
struct Child {
    data: SubagentData,
    active_turn: Option<String>,
    /// Running time already finished, and when the current stretch began. A duration is the time
    /// the child *worked*: frozen once it ends, resumed by a later turn, never the idle gap.
    worked: Duration,
    running_since: Option<Instant>,
    /// The child's own stream has reported a turn. From then on it is the authority on its status,
    /// and the parent's `agentsStates` — the parent's *last known* view — no longer overrides it.
    reported: bool,
    /// Codex reported the thread closed (`thread/closed`), so it is no longer loaded. Cleared when it
    /// starts again — a parent can reload a closed child.
    closed: bool,
}

impl Child {
    fn run(&mut self) {
        self.running_since.get_or_insert_with(Instant::now);
    }

    fn rest(&mut self) {
        if let Some(since) = self.running_since.take() {
            self.worked += since.elapsed();
        }
    }
}

/// Every child thread this session has seen.
#[derive(Debug, Default)]
pub struct CodexSubagents {
    children: HashMap<String, Child>,
    /// Set once Codex refuses direct app-server input on a child thread (multi-agent v2). Once set,
    /// every child snapshot advertises `canInput: false` so the UI falls back to Ask the parent.
    direct_input_refused: bool,
}

impl CodexSubagents {
    /// A notification for the child thread `child`, which the router has already tagged and
    /// normalized. Returns the child's new snapshot when it changed.
    pub fn on_child(
        &mut self,
        method: &str,
        params: &Value,
        child: &str,
        own: &str,
    ) -> Vec<NormalizedEvent> {
        match method {
            "thread/started" => {
                let thread = params.get("thread").unwrap_or(&Value::Null);
                let spawn = thread.pointer("/source/subAgent/thread_spawn");
                let pick = |own_key: &str, spawn_key: &str| {
                    thread
                        .get(own_key)
                        .and_then(Value::as_str)
                        .or_else(|| spawn.and_then(|s| s.get(spawn_key)).and_then(Value::as_str))
                        .map(str::to_string)
                };
                let entry = self.entry(child);
                entry.closed = false;
                entry.data.name =
                    pick("agentNickname", "agent_nickname").or(entry.data.name.take());
                entry.data.agent_type =
                    pick("agentRole", "agent_role").or(entry.data.agent_type.take());
                entry.data.depth = spawn
                    .and_then(|s| s.get("depth"))
                    .and_then(Value::as_i64)
                    .or(entry.data.depth);
                // Nested: a child's child names its parent thread, which is not this session.
                entry.data.parent_subagent_id =
                    pick("parentThreadId", "parent_thread_id").filter(|parent| parent != own);
                entry.data.status = SubagentStatus::Running;
                entry.run();
            }
            "turn/started" => {
                let entry = self.entry(child);
                entry.closed = false;
                entry.active_turn = params
                    .pointer("/turn/id")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                entry.data.status = SubagentStatus::Running;
                // A new run: the last one's failure is not this one's.
                entry.data.error = None;
                entry.reported = true;
                entry.run();
            }
            "turn/completed" => {
                let entry = self.entry(child);
                entry.active_turn = None;
                entry.reported = true;
                entry.rest();
                entry.data.status = match params.pointer("/turn/status").and_then(Value::as_str) {
                    Some("interrupted") => SubagentStatus::Cancelled,
                    Some("failed") => SubagentStatus::Failed,
                    _ => SubagentStatus::Completed,
                };
                if let Some(message) = params
                    .pointer("/turn/error/message")
                    .and_then(Value::as_str)
                {
                    entry.data.error = Some(message.to_string());
                }
            }
            "item/started" => {
                let Some(tool) = tool_name(params.get("item").unwrap_or(&Value::Null)) else {
                    return Vec::new();
                };
                let entry = self.entry(child);
                entry.data.tool_uses = Some(entry.data.tool_uses.unwrap_or(0) + 1);
                entry.data.last_tool_name = Some(tool);
            }
            "item/completed" => {
                // The child's latest words are its activity line, as the TUI's agent row shows.
                let item = params.get("item").unwrap_or(&Value::Null);
                if item["type"] != "agentMessage" {
                    return Vec::new();
                }
                let Some(text) = item["text"]
                    .as_str()
                    .map(first_line)
                    .filter(|t| !t.is_empty())
                else {
                    return Vec::new();
                };
                self.entry(child).data.summary = Some(text);
            }
            "thread/tokenUsage/updated" => {
                let Some(total) = params
                    .pointer("/tokenUsage/total/totalTokens")
                    .and_then(Value::as_i64)
                else {
                    return Vec::new();
                };
                self.entry(child).data.total_tokens = Some(total);
            }
            "thread/closed" => {
                let entry = self.entry(child);
                entry.closed = true;
                entry.active_turn = None;
                entry.reported = true;
                entry.rest();
                if entry.data.status == SubagentStatus::Running {
                    entry.data.status = SubagentStatus::Completed;
                }
            }
            _ => return Vec::new(),
        }
        vec![self.snapshot(child)]
    }

    /// The parent's `collabAgentToolCall`, started or completed: the brief and the spawning call
    /// for a `spawnAgent`, and the parent's view of every receiver's status.
    pub fn on_parent_item(&mut self, item: &Value) -> Vec<NormalizedEvent> {
        if item["type"] != "collabAgentToolCall" {
            return Vec::new();
        }
        let receivers: Vec<String> = item["receiverThreadIds"]
            .as_array()
            .map(|r| {
                r.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let is_spawn = item["tool"] == "spawnAgent";
        let mut touched = Vec::new();
        for child in receivers {
            let entry = self.entry(&child);
            if is_spawn {
                if let Some(id) = item["id"].as_str() {
                    entry.data.tool_call_id = Some(id.to_string());
                }
                if let Some(prompt) = item["prompt"].as_str() {
                    let (prompt, truncated) = truncate_subagent_prompt(prompt);
                    entry
                        .data
                        .description
                        .get_or_insert_with(|| first_line(&prompt));
                    entry.data.prompt = Some(prompt);
                    entry.data.prompt_truncated = truncated.then_some(true);
                }
                entry.data.background = Some(true);
            }
            // The parent's last-known view, used only until the child speaks for itself: a spawn
            // result saying `running` that arrives after the child's own `turn/completed` must not
            // bring a finished agent back.
            let state = item
                .pointer(&format!("/agentsStates/{child}"))
                .filter(|_| !entry.reported);
            if let Some(state) = state {
                let message = state["message"].as_str().map(str::to_string);
                match state["status"].as_str() {
                    Some("completed" | "shutdown") => {
                        entry.data.status = SubagentStatus::Completed;
                        if let Some(message) = message {
                            entry.data.summary = Some(first_line(&message));
                        }
                    }
                    Some("errored") => {
                        entry.data.status = SubagentStatus::Failed;
                        entry.data.error = message;
                    }
                    Some("interrupted") => entry.data.status = SubagentStatus::Cancelled,
                    Some("pendingInit" | "running") => entry.data.status = SubagentStatus::Running,
                    // `notFound`, or a status this build does not know: says nothing about the
                    // child that the child's own stream will not say better.
                    _ => {}
                }
            }
            touched.push(child);
        }
        touched.iter().map(|child| self.snapshot(child)).collect()
    }

    /// The turn a per-agent Stop would interrupt, if the child has one.
    pub fn active_turn(&self, child: &str) -> Option<String> {
        self.children.get(child)?.active_turn.clone()
    }

    /// Whether `child` is a known child thread that has not reported `thread/closed`.
    pub fn is_open(&self, child: &str) -> bool {
        self.children.get(child).is_some_and(|c| !c.closed)
    }

    /// Whether Codex already told us direct input is unsupported (multi-agent v2).
    pub fn direct_input_refused(&self) -> bool {
        self.direct_input_refused
    }

    /// Record that Codex refuses direct child input (multi-agent v2) and emit fresh snapshots for
    /// every open child so clients hide the direct composer immediately.
    pub fn mark_direct_input_refused(&mut self) -> Vec<NormalizedEvent> {
        if self.direct_input_refused {
            return Vec::new();
        }
        self.direct_input_refused = true;
        let open = self.open_children();
        open.iter().map(|child| self.snapshot(child)).collect()
    }

    /// Every child Codex may still have loaded: seen, and not reported closed. Leaving
    /// no-approval mode unloads these (#1417).
    pub fn open_children(&self) -> Vec<String> {
        let mut open: Vec<String> = self
            .children
            .iter()
            .filter(|(_, c)| !c.closed)
            .map(|(id, _)| id.clone())
            .collect();
        open.sort();
        open
    }

    /// Every child that is working: a turn in flight, or reported running before its first turn
    /// was seen — a child just spawned has started but not yet said so. Leaving no-approval mode
    /// waits for these (#1417).
    pub fn working(&self) -> Vec<String> {
        let mut working: Vec<String> = self
            .children
            .iter()
            .filter(|(_, c)| {
                !c.closed && (c.active_turn.is_some() || c.data.status == SubagentStatus::Running)
            })
            .map(|(id, _)| id.clone())
            .collect();
        working.sort();
        working
    }

    /// Every child with a turn in flight, for the session-level Stop.
    pub fn active_turns(&self) -> Vec<(String, String)> {
        self.children
            .iter()
            .filter_map(|(id, c)| Some((id.clone(), c.active_turn.clone()?)))
            .collect()
    }

    fn entry(&mut self, child: &str) -> &mut Child {
        self.children
            .entry(child.to_string())
            .or_insert_with(|| Child {
                data: SubagentData {
                    subagent_id: child.to_string(),
                    tool_call_id: None,
                    parent_subagent_id: None,
                    agent_type: None,
                    name: None,
                    description: None,
                    prompt: None,
                    prompt_truncated: None,
                    background: None,
                    depth: None,
                    status: SubagentStatus::Running,
                    total_tokens: None,
                    tool_uses: None,
                    duration_ms: None,
                    last_tool_name: None,
                    summary: None,
                    error: None,
                    ambient: None,
                    can_stop: None,
                    can_background: None,
                    can_input: None,
                },
                active_turn: None,
                worked: Duration::ZERO,
                running_since: None,
                reported: false,
                closed: false,
            })
    }

    fn snapshot(&self, child: &str) -> NormalizedEvent {
        let Some(entry) = self.children.get(child) else {
            return NormalizedEvent::new(EventKind::Subagent, Value::Null);
        };
        let mut data = entry.data.clone();
        // Worked time by this adapter's clock: the app-server reports no duration for a thread.
        let worked = entry.worked + entry.running_since.map_or(Duration::ZERO, |s| s.elapsed());
        data.duration_ms = i64::try_from(worked.as_millis()).ok();
        data.can_stop = Some(entry.active_turn.is_some());
        data.can_background = Some(false);
        data.can_input = Some(!entry.closed && !self.direct_input_refused);
        NormalizedEvent::new(
            EventKind::Subagent,
            serde_json::to_value(data).unwrap_or(Value::Null),
        )
    }
}

/// The name a child's tool call goes by, or `None` for an item that is not a tool call.
fn tool_name(item: &Value) -> Option<String> {
    match item["type"].as_str()? {
        "mcpToolCall" => Some(format!(
            "mcp__{}__{}",
            item["server"].as_str().unwrap_or("?"),
            item["tool"].as_str().unwrap_or("?")
        )),
        kind @ ("commandExecution"
        | "fileChange"
        | "webSearch"
        | "imageView"
        | "collabAgentToolCall") => Some(kind.to_string()),
        _ => None,
    }
}

fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(200)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn last(events: &[NormalizedEvent]) -> SubagentData {
        serde_json::from_value(events.last().expect("a snapshot").data.clone()).unwrap()
    }

    fn spawn(status: &str) -> Value {
        json!({ "type": "collabAgentToolCall", "id": "call-1", "tool": "spawnAgent",
                "receiverThreadIds": ["c-1"], "prompt": "go",
                "agentsStates": { "c-1": { "status": status, "message": null } } })
    }

    #[test]
    fn the_parents_stale_view_does_not_bring_a_finished_child_back() {
        let mut t = CodexSubagents::default();
        t.on_child(
            "turn/started",
            &json!({ "turn": { "id": "k1" } }),
            "c-1",
            "t-1",
        );
        t.on_child(
            "turn/completed",
            &json!({ "turn": { "id": "k1", "status": "completed" } }),
            "c-1",
            "t-1",
        );
        let after = last(&t.on_parent_item(&spawn("running")));
        assert_eq!(
            after.status,
            SubagentStatus::Completed,
            "the child's own word stands"
        );
        assert_eq!(
            after.tool_call_id.as_deref(),
            Some("call-1"),
            "the join still lands"
        );
    }

    #[test]
    fn before_the_child_speaks_the_parents_view_is_used() {
        let mut t = CodexSubagents::default();
        let first = last(&t.on_parent_item(&spawn("errored")));
        assert_eq!(first.status, SubagentStatus::Failed);
    }

    #[test]
    fn a_new_turn_clears_the_last_ones_failure() {
        let mut t = CodexSubagents::default();
        t.on_child(
            "turn/started",
            &json!({ "turn": { "id": "k1" } }),
            "c-1",
            "t-1",
        );
        let failed = last(&t.on_child(
            "turn/completed",
            &json!({ "turn": { "id": "k1",
            "status": "failed", "error": { "message": "boom" } } }),
            "c-1",
            "t-1",
        ));
        assert_eq!(failed.error.as_deref(), Some("boom"));
        let again = last(&t.on_child(
            "turn/started",
            &json!({ "turn": { "id": "k2" } }),
            "c-1",
            "t-1",
        ));
        assert_eq!(again.error, None);
        assert_eq!(again.status, SubagentStatus::Running);
    }

    #[test]
    fn a_finished_childs_duration_stops_growing() {
        let mut t = CodexSubagents::default();
        t.on_child(
            "turn/started",
            &json!({ "turn": { "id": "k1" } }),
            "c-1",
            "t-1",
        );
        std::thread::sleep(Duration::from_millis(20));
        let done = last(&t.on_child(
            "turn/completed",
            &json!({ "turn": { "id": "k1",
            "status": "completed" } }),
            "c-1",
            "t-1",
        ));
        std::thread::sleep(Duration::from_millis(40));
        let later = last(&t.on_parent_item(&spawn("completed")));
        assert_eq!(later.duration_ms, done.duration_ms, "frozen at the end");
        assert!(done.duration_ms.unwrap() >= 20);
    }

    #[test]
    fn can_input_tracks_open_state_and_v2_refusal() {
        let mut t = CodexSubagents::default();
        let started = last(&t.on_child(
            "thread/started",
            &json!({ "thread": { "id": "c-1" } }),
            "c-1",
            "t-1",
        ));
        assert_eq!(started.can_input, Some(true));
        assert!(t.is_open("c-1"));

        // Completing a turn leaves the child thread open and still accepting follow-ups.
        let done = last(&t.on_child(
            "turn/completed",
            &json!({ "turn": { "id": "k1", "status": "completed" } }),
            "c-1",
            "t-1",
        ));
        assert_eq!(done.can_input, Some(true));

        // A v2 refusal flips every open child to `can_input: false`.
        let refused = t.mark_direct_input_refused();
        assert_eq!(refused.len(), 1);
        assert_eq!(last(&refused).can_input, Some(false));
        assert!(t.direct_input_refused());

        // Subsequent child events stay `can_input: false`.
        let again = last(&t.on_child(
            "turn/started",
            &json!({ "turn": { "id": "k2" } }),
            "c-1",
            "t-1",
        ));
        assert_eq!(again.can_input, Some(false));

        // Closing a child on a fresh tracker also sets `can_input: false`.
        let mut fresh = CodexSubagents::default();
        fresh.on_child(
            "thread/started",
            &json!({ "thread": { "id": "c-2" } }),
            "c-2",
            "t-1",
        );
        let closed = last(&fresh.on_child("thread/closed", &json!({}), "c-2", "t-1"));
        assert_eq!(closed.can_input, Some(false));
        assert!(!fresh.is_open("c-2"));
    }
}
