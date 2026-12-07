//! Claude's subagents, as the CLI reports them live: `system/task_started`, `task_progress`,
//! `task_updated`, `task_notification` and `background_tasks_changed`, plus the conversation frames
//! a subagent produces, which carry `parent_tool_use_id`.
//!
//! Before this, every `system/*` frame collapsed to a bare `status { phase }` — the agent id, its
//! usage, its status and its summary all dropped — and a subagent's own tool calls (and, with
//! `forwardSubagentText`, its text) were normalized as the parent's. Now:
//!
//! - each task frame about an **agent** becomes one `subagent` event, a complete snapshot
//!   (`cadre_protocol::generated::SubagentData`) the reader keeps the newest of per `subagentId`;
//! - every event produced from a frame that ran inside a subagent is tagged with that agent's id
//!   ([`SUBAGENT_ID_KEY`]), which keeps it out of the parent's transcript and lifecycle and hands
//!   it to the subagent's panel;
//! - a `task_notification` also emits the `status { phase: "task_notification", task }` the
//!   transcript mirror already produces, so the client's board closes a background `Agent` row on
//!   a live session exactly as it does on a mirrored one.
//!
//! Stateful, which the rest of `normalize.rs` is not, because a `task_progress` names the task
//! and its usage and nothing else: a snapshot needs what the `task_started` said.
//!
//! **The key is the agent id** (`task_started.task_id`, the `agentId` of
//! `subagents/agent-<id>.jsonl`). A frame names its agent only by the *spawning* tool use, so the
//! tracker keeps that join; a frame that arrives before its agent's `task_started` (not observed on
//! claude 2.1.280, where the start precedes the subagent's first frame) falls back to the tool-use
//! id, which is still unique and still keeps the frame out of the parent.

use std::collections::HashMap;

use crate::claude::wire::{ContentBlock, Message, SystemMessage};
use cadre_protocol::generated::{EventKind, SubagentData, SubagentStatus};
use cadre_protocol::lifecycle::{truncate_subagent_prompt, SUBAGENT_ID_KEY};
use serde_json::{json, Value};

use cadre_adapter::types::NormalizedEvent;

/// The tools that spawn a subagent: `Agent`, and `Task` on builds that predate the rename.
const SPAWN_TOOLS: &[&str] = &["Agent", "Task"];

/// The live subagent map for one Claude session.
#[derive(Debug, Default)]
pub struct SubagentTracker {
    agents: HashMap<String, SubagentData>,
    /// The spawning `tool_use` id → the agent it started.
    spawned_by: HashMap<String, String>,
    /// A `tool_use` id → the agent that *made* the call, so a nested agent's `task_started`
    /// (whose `tool_use_id` is a call inside its parent agent) can name its parent.
    called_by: HashMap<String, String>,
}

impl SubagentTracker {
    /// Tag the events normalized from `msg` when `msg` ran inside a subagent.
    pub fn tag(&mut self, msg: &Message, events: &mut [NormalizedEvent]) {
        let (parent, blocks) = match msg {
            Message::Assistant(m) => (m.parent_tool_use_id.as_deref(), m.message.content.blocks()),
            Message::User(m) => (m.parent_tool_use_id.as_deref(), m.message.content.blocks()),
            _ => return,
        };
        let Some(parent) = parent else { return };
        let agent = self
            .spawned_by
            .get(parent)
            .cloned()
            .unwrap_or_else(|| parent.to_string());
        // Only a spawn can start a nested agent, so only a spawn is worth remembering: recording
        // every call an agent makes would grow with its whole tool traffic for the session's life.
        for block in blocks {
            if let ContentBlock::ToolUse { id, name, .. } = block {
                if SPAWN_TOOLS.contains(&name.as_str()) {
                    self.called_by.insert(id.clone(), agent.clone());
                }
            }
        }
        for event in events {
            if let Some(data) = event.data.as_object_mut() {
                data.insert(SUBAGENT_ID_KEY.into(), json!(agent));
            }
        }
    }

    /// The events for a `system` frame, or `None` when it is not about a subagent — the caller
    /// then keeps its ordinary normalization.
    pub fn observe(&mut self, system: &SystemMessage) -> Option<Vec<NormalizedEvent>> {
        let extra = &system.extra;
        let task_id = extra.get("task_id").and_then(Value::as_str);
        match system.subtype.as_str() {
            "task_started" => {
                let task_id = task_id?;
                let is_agent = str_at(extra, "task_type").is_some_and(|t| t.ends_with("_agent"));
                if !is_agent {
                    return None;
                }
                let tool_call_id = str_at(extra, "tool_use_id");
                let background = bool_at(extra, "is_backgrounded").unwrap_or(false);
                let (prompt, truncated) = str_at(extra, "prompt")
                    .map(|p| truncate_subagent_prompt(&p))
                    .unzip();
                // A resume (the model's `SendMessage` to a finished agent) is started by a call that is
                // not a spawn, so the agent keeps the parent it already had.
                let parent_subagent_id = tool_call_id
                    .as_ref()
                    .and_then(|id| self.called_by.get(id))
                    .cloned()
                    .or_else(|| {
                        self.agents
                            .get(task_id)
                            .and_then(|a| a.parent_subagent_id.clone())
                    });
                // A second start for the same id is a resume — the model's `SendMessage` to a
                // finished agent — and is a new run with a new spawning call: replaced, not merged.
                let data = SubagentData {
                    subagent_id: task_id.to_string(),
                    tool_call_id: tool_call_id.clone(),
                    parent_subagent_id,
                    agent_type: str_at(extra, "subagent_type"),
                    name: None,
                    description: str_at(extra, "description"),
                    prompt,
                    prompt_truncated: truncated.filter(|t| *t),
                    background: Some(background),
                    depth: extra.get("spawn_depth").and_then(Value::as_i64),
                    status: SubagentStatus::Running,
                    total_tokens: None,
                    tool_uses: None,
                    duration_ms: None,
                    last_tool_name: None,
                    summary: None,
                    error: None,
                    ambient: bool_at(extra, "ambient").filter(|a| *a),
                    can_stop: Some(true),
                    can_background: Some(!background && tool_call_id.is_some()),
                    can_input: Some(false),
                };
                if let Some(id) = &tool_call_id {
                    self.spawned_by.insert(id.clone(), task_id.to_string());
                }
                self.agents.insert(task_id.to_string(), data);
                Some(vec![self.snapshot(task_id)])
            }
            "task_progress" => {
                let agent = self.agents.get_mut(task_id?)?;
                apply_usage(agent, extra.get("usage"));
                if let Some(tool) = str_at(extra, "last_tool_name") {
                    agent.last_tool_name = Some(tool);
                }
                // The activity line. A progress frame's `description` is **what it is doing now**
                // ("Running Sleep for 300 seconds", measured), not the task's description, so it
                // must not overwrite that; it is the line to show when the model-written `summary`
                // (progress summaries, off by default) is absent.
                let activity = str_at(extra, "summary").or_else(|| {
                    str_at(extra, "description").filter(|d| agent.description.as_ref() != Some(d))
                });
                if let Some(activity) = activity {
                    agent.summary = Some(activity);
                }
                Some(vec![self.snapshot(task_id?)])
            }
            "task_updated" => {
                let agent = self.agents.get_mut(task_id?)?;
                let patch = extra.get("patch").cloned().unwrap_or(Value::Null);
                if let Some(status) = patch.get("status").and_then(Value::as_str) {
                    agent.status = match status {
                        "completed" => SubagentStatus::Completed,
                        "failed" => SubagentStatus::Failed,
                        "killed" => SubagentStatus::Cancelled,
                        // `pending`, `running`, `paused`: not ended, which is what a reader acts on.
                        _ => SubagentStatus::Running,
                    };
                }
                if let Some(error) = patch.get("error").and_then(Value::as_str) {
                    agent.error = Some(error.to_string());
                }
                if let Some(description) = patch.get("description").and_then(Value::as_str) {
                    agent.description = Some(description.to_string());
                }
                if let Some(background) = patch.get("is_backgrounded").and_then(Value::as_bool) {
                    agent.background = Some(background);
                }
                settle_controls(agent);
                Some(vec![self.snapshot(task_id?)])
            }
            "task_notification" => {
                let task_id = task_id?;
                // The board's close signal, for every task, as the transcript mirror spells it.
                let mut task = serde_json::Map::new();
                task.insert("taskId".into(), json!(task_id));
                for (from, to) in [
                    ("tool_use_id", "toolUseId"),
                    ("status", "status"),
                    ("summary", "summary"),
                ] {
                    if let Some(value) = str_at(extra, from) {
                        task.insert(to.into(), json!(value));
                    }
                }
                let notification = NormalizedEvent::new(
                    EventKind::Status,
                    json!({ "phase": "task_notification", "task": task }),
                );
                let Some(agent) = self.agents.get_mut(task_id) else {
                    return Some(vec![notification]);
                };
                agent.status = match str_at(extra, "status").as_deref() {
                    Some("completed") => SubagentStatus::Completed,
                    Some("failed") => SubagentStatus::Failed,
                    // `stopped`: somebody's Stop, or a worker restart that orphaned it.
                    _ => SubagentStatus::Cancelled,
                };
                // A `stopped` notification's `summary` is only the task description again (#999), so
                // the last activity line is kept; it is used only when there is nothing to keep.
                let stopped = agent.status == SubagentStatus::Cancelled;
                if let Some(summary) = str_at(extra, "summary").filter(|s| !s.is_empty()) {
                    if !stopped || agent.summary.is_none() {
                        agent.summary = Some(summary);
                    }
                }
                apply_usage(agent, extra.get("usage"));
                settle_controls(agent);
                Some(vec![self.snapshot(task_id), notification])
            }
            "background_tasks_changed" => {
                // A level, used only to learn that an agent is now in the background: pruning on it
                // could end an agent whose edge has not arrived (`cadre-claude-sdk/src/tasks.rs`,
                // deleted in #1182, recorded why).
                let listed = extra.get("tasks").and_then(Value::as_array)?;
                let mut out = Vec::new();
                for entry in listed {
                    let Some(id) = entry.get("task_id").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(agent) = self.agents.get_mut(id) else {
                        continue;
                    };
                    // `ambient` flips are why the vendor re-sends the level at all, both ways.
                    let ambient = entry.get("ambient").and_then(Value::as_bool).filter(|a| *a);
                    if agent.background != Some(true) || agent.ambient != ambient {
                        agent.background = Some(true);
                        agent.can_background = Some(false);
                        agent.ambient = ambient;
                        out.push(self.snapshot(id));
                    }
                }
                // Not about any agent this session tracks: keep the ordinary normalization.
                (!out.is_empty()).then_some(out)
            }
            _ => None,
        }
    }

    fn snapshot(&self, task_id: &str) -> NormalizedEvent {
        let data = self
            .agents
            .get(task_id)
            .and_then(|agent| serde_json::to_value(agent).ok())
            .unwrap_or(Value::Null);
        NormalizedEvent::new(EventKind::Subagent, data)
    }
}

/// Once an agent has ended there is nothing to stop and nothing to background.
fn settle_controls(agent: &mut SubagentData) {
    let running = agent.status == SubagentStatus::Running;
    agent.can_stop = Some(running);
    agent.can_background =
        Some(running && agent.background != Some(true) && agent.tool_call_id.is_some());
}

fn apply_usage(agent: &mut SubagentData, usage: Option<&Value>) {
    let Some(usage) = usage else { return };
    if let Some(n) = usage.get("total_tokens").and_then(Value::as_i64) {
        agent.total_tokens = Some(n);
    }
    if let Some(n) = usage.get("tool_uses").and_then(Value::as_i64) {
        agent.tool_uses = Some(n);
    }
    if let Some(n) = usage.get("duration_ms").and_then(Value::as_i64) {
        agent.duration_ms = Some(n);
    }
}

fn str_at(extra: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    extra.get(key).and_then(Value::as_str).map(str::to_string)
}

fn bool_at(extra: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    extra.get(key).and_then(Value::as_bool)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::normalize::normalize_sdk_message;
    use crate::claude::wire::Inbound;

    fn message(frame: Value) -> Message {
        match Inbound::from_value(frame) {
            Inbound::Message(m) => m,
            other => panic!("not a message: {other:?}"),
        }
    }

    /// What the pump does with one frame.
    fn feed(tracker: &mut SubagentTracker, frame: Value) -> Vec<NormalizedEvent> {
        let msg = message(frame);
        let mut events = match &msg {
            Message::System(system) => tracker
                .observe(system)
                .unwrap_or_else(|| normalize_sdk_message(&msg)),
            _ => normalize_sdk_message(&msg),
        };
        tracker.tag(&msg, &mut events);
        events
    }

    fn subagent(events: &[NormalizedEvent]) -> SubagentData {
        let event = events
            .iter()
            .find(|e| e.kind == EventKind::Subagent)
            .expect("a subagent event");
        serde_json::from_value(event.data.clone()).expect("SubagentData")
    }

    const AGENT: &str = "a0105c90646a6a5ce";
    const SPAWN: &str = "toolu_01VG";

    /// The frames of the live run in the research report (claude 2.1.280), in order.
    fn started() -> Value {
        json!({"type":"system","subtype":"task_started","task_id":AGENT,"tool_use_id":SPAWN,
               "description":"Simple addition question","subagent_type":"general-purpose",
               "is_backgrounded":false,"spawn_depth":1,"task_type":"local_agent",
               "prompt":"What is 2+2?","session_id":"s","uuid":"u"})
    }

    #[test]
    fn a_started_agent_is_a_typed_running_snapshot_and_not_a_bare_status() {
        let mut t = SubagentTracker::default();
        let events = feed(&mut t, started());
        assert_eq!(events.len(), 1, "{events:?}");
        let data = subagent(&events);
        assert_eq!(data.subagent_id, AGENT);
        assert_eq!(data.tool_call_id.as_deref(), Some(SPAWN));
        assert_eq!(data.agent_type.as_deref(), Some("general-purpose"));
        assert_eq!(
            data.description.as_deref(),
            Some("Simple addition question")
        );
        assert_eq!(data.prompt.as_deref(), Some("What is 2+2?"));
        assert_eq!(data.prompt_truncated, None);
        assert_eq!(data.background, Some(false));
        assert_eq!(data.depth, Some(1));
        assert_eq!(data.status, SubagentStatus::Running);
        assert_eq!(
            (data.can_stop, data.can_background),
            (Some(true), Some(true))
        );
        // The event is about the agent, so it carries the tag every subagent event carries.
        assert_eq!(events[0].data[SUBAGENT_ID_KEY], AGENT);
    }

    #[test]
    fn progress_and_the_end_update_the_snapshot_and_the_end_closes_the_board_row() {
        let mut t = SubagentTracker::default();
        feed(&mut t, started());
        let progress = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"task_progress",
            "task_id":AGENT,"tool_use_id":SPAWN,"description":"Running Sleep","usage":
            {"total_tokens":19747,"tool_uses":1,"duration_ms":6708},"last_tool_name":"Bash",
            "summary":"Sleeping for a while","session_id":"s"}),
        ));
        assert_eq!(progress.total_tokens, Some(19747));
        assert_eq!(progress.tool_uses, Some(1));
        assert_eq!(progress.duration_ms, Some(6708));
        assert_eq!(progress.last_tool_name.as_deref(), Some("Bash"));
        assert_eq!(progress.summary.as_deref(), Some("Sleeping for a while"));
        assert_eq!(
            progress.prompt.as_deref(),
            Some("What is 2+2?"),
            "a snapshot, not a patch"
        );
        assert_eq!(
            progress.description.as_deref(),
            Some("Simple addition question"),
            "a progress frame's description is its activity, not the task's"
        );
        let plain = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"task_progress","task_id":AGENT,
                "description":"Running Sleep for 300 seconds",
                "usage":{"total_tokens":1,"tool_uses":1,"duration_ms":1},"session_id":"s"}),
        ));
        assert_eq!(
            plain.summary.as_deref(),
            Some("Running Sleep for 300 seconds")
        );

        let updated = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"task_updated",
            "task_id":AGENT,"patch":{"status":"completed","end_time":1},"session_id":"s"}),
        ));
        assert_eq!(updated.status, SubagentStatus::Completed);
        assert_eq!(
            (updated.can_stop, updated.can_background),
            (Some(false), Some(false))
        );

        let end = feed(
            &mut t,
            json!({"type":"system","subtype":"task_notification",
            "task_id":AGENT,"tool_use_id":SPAWN,"status":"completed","summary":"4",
            "usage":{"total_tokens":22844,"tool_uses":0,"duration_ms":7179},
            "output_file":"/tmp/x","session_id":"s"}),
        );
        let done = subagent(&end);
        assert_eq!(done.summary.as_deref(), Some("4"));
        assert_eq!(done.total_tokens, Some(22844));
        let row = end
            .iter()
            .find(|e| e.kind == EventKind::Status)
            .expect("the board's signal");
        assert_eq!(row.data["phase"], "task_notification");
        assert_eq!(row.data["task"]["toolUseId"], SPAWN);
        assert!(
            row.data.get(SUBAGENT_ID_KEY).is_none(),
            "the board reads it: not tagged"
        );
    }

    #[test]
    fn a_stop_is_cancelled_and_a_killed_patch_is_too() {
        let mut t = SubagentTracker::default();
        feed(&mut t, started());
        let killed = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"task_updated",
            "task_id":AGENT,"patch":{"status":"killed"},"session_id":"s"}),
        ));
        assert_eq!(killed.status, SubagentStatus::Cancelled);
        let stopped = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"task_notification",
            "task_id":AGENT,"status":"stopped","output_file":"","summary":"sleeper","session_id":"s"}),
        ));
        assert_eq!(stopped.status, SubagentStatus::Cancelled);
    }

    /// #999: the `stopped` notification's `summary` is the task description, not a result, so the
    /// last activity line stays on the panel.
    #[test]
    fn a_stopped_agent_keeps_its_last_activity_as_the_summary() {
        let mut t = SubagentTracker::default();
        feed(&mut t, started());
        feed(
            &mut t,
            json!({"type":"system","subtype":"task_progress","task_id":AGENT,
                "description":"Running Sleep","summary":"Sleeping for a while",
                "usage":{"total_tokens":1,"tool_uses":1,"duration_ms":1},"session_id":"s"}),
        );
        let stopped = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"task_notification","task_id":AGENT,
                "status":"stopped","output_file":"","summary":"Simple addition question",
                "session_id":"s"}),
        ));
        assert_eq!(stopped.status, SubagentStatus::Cancelled);
        assert_eq!(stopped.summary.as_deref(), Some("Sleeping for a while"));

        // With no activity to keep, the notification's line is still better than nothing.
        let mut t = SubagentTracker::default();
        feed(&mut t, started());
        let bare = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"task_notification","task_id":AGENT,
                "status":"stopped","output_file":"","summary":"sleeper","session_id":"s"}),
        ));
        assert_eq!(bare.summary.as_deref(), Some("sleeper"));
    }

    #[test]
    fn the_subagents_frames_are_tagged_with_its_id_and_the_parents_are_not() {
        let mut t = SubagentTracker::default();
        let parent = feed(
            &mut t,
            json!({"type":"assistant","parent_tool_use_id":null,"message":
            {"content":[{"type":"tool_use","id":SPAWN,"name":"Agent","input":{"prompt":"p"}}]},
            "session_id":"s"}),
        );
        assert!(parent[0].data.get(SUBAGENT_ID_KEY).is_none());
        feed(&mut t, started());
        let inside = feed(
            &mut t,
            json!({"type":"assistant","parent_tool_use_id":SPAWN,"message":
            {"content":[{"type":"text","text":"4"},
                        {"type":"tool_use","id":"toolu_inner","name":"Bash","input":{}}]},
            "session_id":"s"}),
        );
        assert_eq!(inside.len(), 2);
        assert!(
            inside.iter().all(|e| e.data[SUBAGENT_ID_KEY] == AGENT),
            "{inside:?}"
        );
        let result = feed(
            &mut t,
            json!({"type":"user","parent_tool_use_id":SPAWN,"message":
            {"content":[{"type":"tool_result","tool_use_id":"toolu_inner","content":"ok"}]},
            "session_id":"s"}),
        );
        assert_eq!(result[0].data[SUBAGENT_ID_KEY], AGENT);
    }

    #[test]
    fn a_nested_agent_names_the_agent_that_spawned_it() {
        let mut t = SubagentTracker::default();
        feed(&mut t, started());
        feed(
            &mut t,
            json!({"type":"assistant","parent_tool_use_id":SPAWN,"message":
            {"content":[{"type":"tool_use","id":"toolu_nested","name":"Agent","input":{}}]},
            "session_id":"s"}),
        );
        let nested = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"task_started",
            "task_id":"a-nested","tool_use_id":"toolu_nested","description":"d",
            "task_type":"local_agent","spawn_depth":2,"is_backgrounded":false,"session_id":"s"}),
        ));
        assert_eq!(nested.parent_subagent_id.as_deref(), Some(AGENT));
        assert_eq!(nested.depth, Some(2));
        // Resumed by a `SendMessage` — a call that is not a spawn: it keeps its parent.
        let resumed = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"task_started","task_id":"a-nested",
                "tool_use_id":"toolu_sendmessage","description":"d","task_type":"local_agent",
                "is_backgrounded":true,"session_id":"s"}),
        ));
        assert_eq!(resumed.parent_subagent_id.as_deref(), Some(AGENT));
    }

    #[test]
    fn a_long_brief_is_cut_and_says_so() {
        let mut t = SubagentTracker::default();
        let mut frame = started();
        frame["prompt"] = json!("é".repeat(2500));
        let data = subagent(&feed(&mut t, frame));
        assert_eq!(data.prompt.unwrap().chars().count(), 2000);
        assert_eq!(data.prompt_truncated, Some(true));
    }

    #[test]
    fn a_background_shell_keeps_its_ordinary_status_and_moving_an_agent_is_noted() {
        let mut t = SubagentTracker::default();
        let shell = feed(
            &mut t,
            json!({"type":"system","subtype":"task_started","task_id":"b1",
            "task_type":"local_bash","description":"sleep 400","is_backgrounded":true,
            "session_id":"s"}),
        );
        assert_eq!(shell[0].kind, EventKind::Status);
        feed(&mut t, started());
        let moved = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"background_tasks_changed",
            "tasks":[{"task_id":AGENT,"task_type":"local_agent","description":"d"}],"session_id":"s"}),
        ));
        assert_eq!(moved.background, Some(true));
        assert_eq!(moved.can_background, Some(false));
        let quiet = subagent(&feed(
            &mut t,
            json!({"type":"system","subtype":"background_tasks_changed",
                "tasks":[{"task_id":AGENT,"task_type":"local_agent","description":"d","ambient":true}],
                "session_id":"s"}),
        ));
        assert_eq!(quiet.ambient, Some(true), "an ambient flip is news");
    }
}
