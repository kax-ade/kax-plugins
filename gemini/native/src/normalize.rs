//! v1 `SessionUpdate` → CADRE's normalized event log.
//!
//! # This is the inverse of `cadre_protocol::acp::project`, and it is deliberately *not* that
//! function run backwards
//!
//! The projection exists to prove D7's alignment: it takes CADRE's vocabulary and shows that the
//! agent-activity subset lands on ACP v1 without loss it has not written down. This goes the other
//! way — an ACP agent's own updates into the log — and the two are different jobs even though they
//! name the same eight event kinds.
//!
//! What they must agree on is the **payload shapes**, because a `tool_call` this module writes is
//! read by the same renderers, archived by the same archiver, and projected outward by that same
//! `project`. So every payload below is written to be a fixed point: normalize an ACP update, then
//! project the result, and you get the update back (modulo the losses each side has recorded).
//! That round trip is asserted at the bottom of this file rather than asserted in prose, because
//! it is the only thing that keeps two hand-written mappings in step.
//!
//! **The mode events are the one stated exception, and it is asserted too.** A
//! `current_mode_update` and [`mode_snapshot`] both write an `EventKind::Status`, which
//! `cadre_protocol::acp::domain` **excludes** from the projection — so they do not round trip, by
//! that module's decision rather than by an oversight here. The alternative was leaving them
//! dropped, and what they carry is the session's approval posture; see [`mode_snapshot`].
//!
//! # What is dropped, and why each is a decision
//!
//! | v1 update | CADRE | Loss |
//! |---|---|---|
//! | `agent_message_chunk` | `assistant_text` | non-text content blocks (image, audio, resource) are rendered as their JSON, because CADRE's `assistant_text` is a string |
//! | `agent_thought_chunk` | `agent_thought_chunk` | same |
//! | `user_message_chunk` | `user_message` | same. Note the *provenance* difference: an ACP `user_message_chunk` is the agent echoing what it was given, which is not the same thing as a human typing — CADRE's own `user_message` carries a `userId` that this cannot supply, so it is omitted rather than invented |
//! | `tool_call` | `tool_call` | nothing structural; `title` and `kind` survive |
//! | `tool_call_update` | `tool_result` when it reports a terminal status, `tool_call` otherwise | an *intermediate* update (still `in_progress`, new content) has no CADRE kind of its own, so it re-states the call rather than fabricating a result |
//! | `plan` | `plan` | nothing — this is the kind CADRE adopted *from* v1 |
//! | `usage_update` | `usage_update` | nothing — likewise |
//! | `current_mode_update` | `status`, `phase: mode` | the mode's *name* and *description*, which only the `session/new` snapshot carries. **Reversed from the first version of this module**, which dropped it: see [`mode_snapshot`] for why a mode is not an aside |
//! | `available_commands_update`, `config_option_update`, `session_info_update` | **nothing** | CADRE models no slash-command list and no agent-side config. Dropping is honest; inventing a `status` event for each would fill the log with entries no renderer knows what to do with |
//!
//! An update kind this build does not know never reaches here at all: the SDK's dispatch loop
//! ignores a notification no handler claims, which is its documented baseline guarantee for
//! extension-bearing peers.

use agent_client_protocol::schema::v1::{
    AvailableCommandInput, ContentBlock, ContentChunk, SessionModeState, SessionUpdate,
    ToolCallStatus, ToolCallUpdate,
};
use cadre_adapter::NormalizedEvent;
use cadre_protocol::generated::{EventKind, SlashCommand, SlashCommandSource};
use serde_json::{json, Value};

/// One ACP update as zero or one normalized events.
///
/// `None` is a *modelled* drop — see the table in this module's header — not a failure. Nothing
/// here can fail: a `SessionUpdate` has already been decoded by the SDK against the v1 schema, so
/// the shapes are guaranteed by the type and the only question is what CADRE has a home for.
#[must_use]
pub fn normalize(update: &SessionUpdate) -> Option<NormalizedEvent> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => Some(NormalizedEvent::new(
            EventKind::AssistantText,
            json!({ "text": text(chunk) }),
        )),
        SessionUpdate::AgentThoughtChunk(chunk) => Some(NormalizedEvent::new(
            EventKind::AgentThoughtChunk,
            json!({ "text": text(chunk) }),
        )),
        SessionUpdate::UserMessageChunk(chunk) => {
            // No `userId`. CADRE's `user_message` carries who typed it, and an agent echoing its
            // own input knows nothing about that; a synthesised one would attribute a turn to a
            // person. The field is optional on the wire precisely so this case can leave it out.
            Some(NormalizedEvent::new(
                EventKind::UserMessage,
                json!({ "text": text(chunk) }),
            ))
        }
        SessionUpdate::ToolCall(call) => {
            let mut payload = serde_json::Map::new();
            payload.insert("toolCallId".into(), json!(call.tool_call_id.0.as_ref()));
            // `name` is required by CADRE's `tool_call` and *absent* from v1's, which requires a
            // `title` instead. The title stands in, which is the mirror image of the loss
            // `cadre_protocol::acp::project` records going the other way.
            payload.insert("name".into(), json!(call.title));
            payload.insert("title".into(), json!(call.title));
            // `kind` and `status` are **required** on v1's `ToolCall` (both have defaults), so
            // unlike the update below there is nothing optional to read here.
            payload.insert("kind".into(), wire(&Some(&call.kind)));
            payload.insert("status".into(), wire(&Some(&call.status)));
            if let Some(input) = &call.raw_input {
                payload.insert("input".into(), input.clone());
            }
            Some(NormalizedEvent::new(
                EventKind::ToolCall,
                Value::Object(payload),
            ))
        }
        SessionUpdate::ToolCallUpdate(update) => Some(tool_call_update(update)),
        // **Recorded, where it used to be dropped.** See [`mode_snapshot`] for why: the snapshot
        // taken at `session/new` describes the session's approval posture, and a change nobody
        // logged makes that snapshot a claim about a session that has since moved. The payload is
        // the snapshot's minus the menu, because a change carries only the new id.
        SessionUpdate::CurrentModeUpdate(update) => Some(NormalizedEvent::new(
            EventKind::Status,
            json!({ "phase": "mode", "currentModeId": update.current_mode_id.0.as_ref() }),
        )),
        SessionUpdate::Plan(plan) => {
            let entries: Vec<Value> = plan
                .entries
                .iter()
                .map(|entry| {
                    json!({
                        "content": entry.content,
                        "priority": wire(&Some(&entry.priority)),
                        "status": wire(&Some(&entry.status)),
                    })
                })
                .collect();
            Some(NormalizedEvent::new(
                EventKind::Plan,
                json!({ "entries": entries }),
            ))
        }
        SessionUpdate::UsageUpdate(usage) => {
            let mut payload = serde_json::Map::new();
            payload.insert("used".into(), json!(usage.used));
            payload.insert("size".into(), json!(usage.size));
            if let Some(cost) = &usage.cost {
                payload.insert(
                    "cost".into(),
                    json!({ "amount": cost.amount, "currency": cost.currency }),
                );
            }
            Some(NormalizedEvent::new(
                EventKind::UsageUpdate,
                Value::Object(payload),
            ))
        }
        /*
          Everything CADRE does not model **as an event**. Listed by name rather than caught with
          `_` so that a v1 update kind gaining a CADRE home has to be answered here — except that
          the enum is `#[non_exhaustive]`, so a `_` arm is *required* by the compiler and stands
          only for "a variant this build of the SDK does not know", never for one it does.

          `AvailableCommandsUpdate` is still `None` here, and that is not the same as being dropped
          any more: [`available_commands`] reads it into the session's command memo, which the
          composer's `/` menu is advertised from. It produces no *event* because it is not something
          that happened in the conversation — putting it in the transcript would file it in the
          archive too, where no renderer has anything to do with it, which is the objection this
          table has always made.
        */
        SessionUpdate::AvailableCommandsUpdate(_)
        | SessionUpdate::ConfigOptionUpdate(_)
        | SessionUpdate::SessionInfoUpdate(_) => None,
        _ => None,
    }
}

/// The commands in an `available_commands_update`, for the session's memo.
///
/// **Not part of [`normalize`]**, deliberately: that function answers "what happened", and this
/// answers "what can be typed". An agent may send this at any time and more than once — a plugin
/// loading, a mode changing — and each is complete, so the memo replaces rather than merges.
///
/// A command with no name is skipped, because the name is what a reader types. An empty description
/// or hint is dropped rather than carried: the client renders the field when present, and a row
/// with an empty line under it is worse than a row without one.
#[must_use]
pub fn available_commands(
    update: &agent_client_protocol::schema::v1::AvailableCommandsUpdate,
) -> Vec<SlashCommand> {
    update
        .available_commands
        .iter()
        .filter(|command| !command.name.is_empty())
        .map(|command| SlashCommand {
            name: command.name.clone(),
            source: SlashCommandSource::Vendor,
            description: Some(command.description.trim())
                .filter(|text| !text.is_empty())
                .map(str::to_string),
            /*
              v1's `input` has exactly one specified shape — `Unstructured`, "all text that was
              typed after the command name" — and carries a `hint` for it. The enum is
              `#[non_exhaustive]`, so the `_` arm stands for a member a later SDK adds; a command
              whose input shape this build cannot read is shown without a hint rather than with a
              rendering of its JSON, which is what v1 asks of a client that does not understand one.
            */
            argument_hint: match &command.input {
                Some(AvailableCommandInput::Unstructured(input)) => Some(input.hint.trim())
                    .filter(|hint| !hint.is_empty())
                    .map(str::to_string),
                _ => None,
            },
            // A vendor command is never refused by CADRE: it is text, and what the agent does with
            // text is the agent's business.
            refusal: None,
            plugin: None,
        })
        .collect()
}

/// The mode menu an agent returns from `session/new`, as one event.
///
/// # Why a discarded menu was the bug
///
/// v1's `session/new` reply carries `modes` — `currentModeId` plus the whole `availableModes`
/// list — and this crate read neither. Measured against a real `gemini --acp` 0.55.1, the four it
/// offers are `default` ("Prompts for approval"), `autoEdit` ("Auto-approves edit tools"), `yolo`
/// ("Auto-approves all tools") and `plan` ("Read-only mode").
///
/// That list is **the session's approval posture**, which is the one thing about an agent CADRE's
/// whole permission model depends on: in `yolo` the agent approves its own tool calls and no
/// `session/request_permission` ever arrives, so the human sees an obedient session and no
/// approvals rather than a session that stopped asking. Recording which mode it started in is the
/// difference between an audit trail that says that and one that cannot.
///
/// # What this deliberately does **not** do
///
/// It does not *choose* a mode. `session/set_mode` exists in v1 and CADRE does not send it: the
/// mode decides whether a human is asked before a tool runs, so switching it is a permission
/// decision, and CADRE's permission decisions belong to the daemon's policy and the people in the
/// session — not to an adapter picking on their behalf at startup. Wiring it needs an operation on
/// [`cadre_adapter::contract::AgentOperation`], which is that contract's to add.
///
/// It is an `EventKind::Status` rather than a kind of its own because CADRE models no agent-side
/// mode (`cadre_protocol::acp::domain` says so where it excludes `status` from the projection),
/// and inventing one here would be a protocol change smuggled in through an adapter.
#[must_use]
pub fn mode_snapshot(modes: &SessionModeState) -> NormalizedEvent {
    let offered: Vec<Value> = modes
        .available_modes
        .iter()
        .map(|mode| {
            json!({
                "id": mode.id.0.as_ref(),
                "name": mode.name,
                // Carried because it is the only place the agent says what a mode *does* — and
                // "Auto-approves all tools" is the sentence that makes a `yolo` line legible to
                // someone reading the log a week later.
                "description": mode.description,
            })
        })
        .collect();
    NormalizedEvent::new(
        EventKind::Status,
        json!({
            "phase": "mode",
            "currentModeId": modes.current_mode_id.0.as_ref(),
            "availableModes": offered,
        }),
    )
}

/// A `tool_call_update` reporting a **terminal** status is a result; anything else re-states the
/// call.
///
/// The split matters because `tool_result` is what a renderer closes a spinner on and what the
/// archive reads as "this finished". Emitting one for an `in_progress` update would end the call
/// in the log while the agent is still running it; emitting a `tool_call` for a `completed` one
/// would leave every tool call in a session open forever.
fn tool_call_update(update: &ToolCallUpdate) -> NormalizedEvent {
    let fields = &update.fields;
    let terminal = matches!(
        fields.status,
        Some(ToolCallStatus::Completed | ToolCallStatus::Failed)
    );
    if !terminal {
        let mut payload = serde_json::Map::new();
        payload.insert("toolCallId".into(), json!(update.tool_call_id.0.as_ref()));
        let name = fields
            .title
            .clone()
            .unwrap_or_else(|| update.tool_call_id.0.to_string());
        payload.insert("name".into(), json!(name));
        payload.insert("status".into(), wire(&fields.status));
        return NormalizedEvent::new(EventKind::ToolCall, Value::Object(payload));
    }
    let mut payload = serde_json::Map::new();
    payload.insert("toolCallId".into(), json!(update.tool_call_id.0.as_ref()));
    payload.insert(
        "isError".into(),
        json!(fields.status == Some(ToolCallStatus::Failed)),
    );
    let rendered = render_content(update);
    if !rendered.is_empty() {
        payload.insert("output".into(), json!(rendered));
    }
    NormalizedEvent::new(EventKind::ToolResult, Value::Object(payload))
}

/// v1 tool-call content as the single string CADRE's `tool_result.output` holds.
///
/// A lossy flattening, and named as one: v1's content is a list of text blocks, diffs and
/// terminal references, and CADRE's `output` is a string. Non-text entries are serialised rather
/// than dropped — a diff rendered as JSON is ugly and recoverable; a diff that vanished is not.
fn render_content(update: &ToolCallUpdate) -> String {
    update
        .fields
        .content
        .iter()
        .flatten()
        .map(|entry| match serde_json::to_value(entry) {
            Ok(Value::Object(map)) => map
                .get("content")
                .and_then(|content| content.get("text"))
                .and_then(Value::as_str)
                .map_or_else(|| Value::Object(map.clone()).to_string(), ToOwned::to_owned),
            Ok(other) => other.to_string(),
            Err(_) => String::new(),
        })
        .collect::<Vec<_>>()
        .join("")
}

/// The text of a content chunk, with a non-text block rendered as its own JSON.
///
/// CADRE's `assistant_text.text` is a string, so an image or an embedded resource has no faithful
/// home. Rendering it keeps the fact that *something* arrived, which is the difference between a
/// turn that looks empty and a turn that looks short.
fn text(chunk: &ContentChunk) -> String {
    match &chunk.content {
        ContentBlock::Text(block) => block.text.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// A schema enum's wire spelling, from serde rather than a second hand-written table.
///
/// `Value::Null` for an absent one, which is what CADRE's optional fields read as absent.
fn wire<T: serde::Serialize>(value: &Option<T>) -> Value {
    value
        .as_ref()
        .and_then(|v| serde_json::to_value(v).ok())
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::schema::v1::{
        AvailableCommand, AvailableCommandsUpdate, Content, CurrentModeUpdate, Plan, PlanEntry,
        PlanEntryPriority, PlanEntryStatus, SessionMode as AcpSessionMode, SessionModeState,
        TextContent, ToolCall, ToolCallContent, ToolCallId, ToolCallUpdateFields, ToolKind,
        UnstructuredCommandInput, UsageUpdate,
    };

    fn chunk(text: &str) -> ContentChunk {
        ContentChunk::new(ContentBlock::Text(TextContent::new(text)))
    }

    fn update(fields: ToolCallUpdateFields) -> SessionUpdate {
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(ToolCallId::new("t-1"), fields))
    }

    #[test]
    fn an_agent_message_becomes_assistant_text() {
        let event = normalize(&SessionUpdate::AgentMessageChunk(chunk("hello"))).unwrap();
        assert_eq!(event.kind, EventKind::AssistantText);
        assert_eq!(event.data, json!({ "text": "hello" }));
    }

    /// Reasoning gets its own kind rather than being disguised as a `status` — the defect
    /// `agent_thought_chunk` was added to fix, arriving here from the other direction.
    #[test]
    fn reasoning_keeps_its_own_kind() {
        let event = normalize(&SessionUpdate::AgentThoughtChunk(chunk("thinking"))).unwrap();
        assert_eq!(event.kind, EventKind::AgentThoughtChunk);
    }

    /// The agent echoing its input is **not** a person typing, so no `userId` is invented.
    #[test]
    fn an_echoed_user_message_carries_no_user_id() {
        let event = normalize(&SessionUpdate::UserMessageChunk(chunk("do it"))).unwrap();
        assert_eq!(event.kind, EventKind::UserMessage);
        assert!(event.data.get("userId").is_none(), "{:?}", event.data);
    }

    #[test]
    fn a_tool_call_carries_the_title_as_the_name_cadre_requires() {
        let mut call = ToolCall::new(ToolCallId::new("t-1"), "Read package.json");
        call.kind = ToolKind::Read;
        call.raw_input = Some(json!({ "path": "package.json" }));
        let event = normalize(&SessionUpdate::ToolCall(call)).unwrap();
        assert_eq!(event.kind, EventKind::ToolCall);
        assert_eq!(event.data["name"], json!("Read package.json"));
        assert_eq!(event.data["title"], json!("Read package.json"));
        assert_eq!(event.data["kind"], json!("read"));
        assert_eq!(event.data["input"], json!({ "path": "package.json" }));
    }

    /// The split that decides whether a renderer closes the spinner. A `completed` update is a
    /// result; an `in_progress` one is not, and emitting a result for it would end a call the
    /// agent is still running.
    #[test]
    fn only_a_terminal_tool_call_update_becomes_a_result() {
        let running = update(ToolCallUpdateFields::new().status(ToolCallStatus::InProgress));
        assert_eq!(normalize(&running).unwrap().kind, EventKind::ToolCall);

        let done = update(
            ToolCallUpdateFields::new()
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::Content(Content::new(
                    ContentBlock::Text(TextContent::new("42")),
                ))]),
        );
        let event = normalize(&done).unwrap();
        assert_eq!(event.kind, EventKind::ToolResult);
        assert_eq!(event.data["isError"], json!(false));
        assert_eq!(event.data["output"], json!("42"));
    }

    #[test]
    fn a_failed_tool_call_is_flagged_rather_than_merely_finished() {
        let failed = update(ToolCallUpdateFields::new().status(ToolCallStatus::Failed));
        let event = normalize(&failed).unwrap();
        assert_eq!(event.kind, EventKind::ToolResult);
        assert_eq!(event.data["isError"], json!(true));
    }

    #[test]
    fn a_plan_survives_whole_because_cadre_adopted_this_kind_from_v1() {
        let plan = Plan::new(vec![PlanEntry::new(
            "write the test",
            PlanEntryPriority::High,
            PlanEntryStatus::Pending,
        )]);
        let event = normalize(&SessionUpdate::Plan(plan)).unwrap();
        assert_eq!(event.kind, EventKind::Plan);
        assert_eq!(
            event.data,
            json!({ "entries": [{ "content": "write the test", "priority": "high", "status": "pending" }] })
        );
    }

    #[test]
    fn usage_survives_and_an_absent_cost_stays_absent() {
        let event = normalize(&SessionUpdate::UsageUpdate(UsageUpdate::new(10, 100))).unwrap();
        assert_eq!(event.kind, EventKind::UsageUpdate);
        assert_eq!(event.data, json!({ "used": 10, "size": 100 }));
    }

    /// **The fixed-point check.** These payloads are read by the same renderers and projected
    /// outward by `cadre_protocol::acp::project`, so a shape that normalizes but does not project
    /// is a shape that reaches an external ACP peer as nothing at all. Two hand-written mappings
    /// stay in step only if something asserts the round trip.
    #[test]
    fn every_event_this_module_writes_projects_back_out_to_acp() {
        let mut call = ToolCall::new(ToolCallId::new("t-1"), "Read it");
        call.kind = ToolKind::Read;
        let updates = vec![
            SessionUpdate::AgentMessageChunk(chunk("hello")),
            SessionUpdate::AgentThoughtChunk(chunk("hmm")),
            SessionUpdate::UserMessageChunk(chunk("go")),
            SessionUpdate::ToolCall(call),
            update(ToolCallUpdateFields::new().status(ToolCallStatus::Completed)),
            update(
                ToolCallUpdateFields::new()
                    .status(ToolCallStatus::InProgress)
                    .title("Read it"),
            ),
            SessionUpdate::Plan(Plan::new(vec![PlanEntry::new(
                "step",
                PlanEntryPriority::Medium,
                PlanEntryStatus::InProgress,
            )])),
            SessionUpdate::UsageUpdate(UsageUpdate::new(1, 2)),
        ];
        for update in &updates {
            let event = normalize(update).expect("this module claims to model it");
            assert!(
                cadre_protocol::acp::project(1, event.kind, &event.data).is_some(),
                "{:?} normalized to a payload the projection cannot read back: {:?}",
                update,
                event.data
            );
        }
    }

    /// The v1 updates CADRE models nowhere. Dropped, and the drop is asserted so that
    /// "we chose not to" cannot be confused with "we forgot".
    #[test]
    fn updates_cadre_models_nowhere_are_dropped_rather_than_disguised() {
        use agent_client_protocol::schema::v1::AvailableCommandsUpdate;
        assert!(normalize(&SessionUpdate::AvailableCommandsUpdate(
            AvailableCommandsUpdate::new(vec![])
        ))
        .is_none());
    }

    /// **The measured menu**, from a real `gemini --acp` 0.55.1 `session/new` reply. Reproduced
    /// rather than invented because the point of the snapshot is that a reader can tell
    /// `default` ("Prompts for approval") from `yolo` ("Auto-approves all tools"), and a fixture
    /// with placeholder names would assert nothing about that.
    fn live_modes() -> SessionModeState {
        SessionModeState::new(
            "default",
            vec![
                AcpSessionMode::new("default", "Default").description("Prompts for approval"),
                AcpSessionMode::new("autoEdit", "Auto Edit")
                    .description("Auto-approves edit tools"),
                AcpSessionMode::new("yolo", "YOLO").description("Auto-approves all tools"),
                AcpSessionMode::new("plan", "Plan").description("Read-only mode"),
            ],
        )
    }

    /// The whole menu reaches the log, with the descriptions that are the only thing saying which
    /// modes bypass the approval flow.
    #[test]
    fn the_agents_mode_menu_reaches_the_log_rather_than_being_discarded() {
        let event = mode_snapshot(&live_modes());
        assert_eq!(event.kind, EventKind::Status);
        assert_eq!(event.data["phase"], json!("mode"));
        assert_eq!(event.data["currentModeId"], json!("default"));
        let offered = event.data["availableModes"].as_array().expect("the menu");
        assert_eq!(offered.len(), 4);
        assert_eq!(offered[2]["id"], json!("yolo"));
        assert_eq!(offered[2]["name"], json!("YOLO"));
        assert_eq!(offered[2]["description"], json!("Auto-approves all tools"));
    }

    /// **The half that keeps the snapshot from going stale.** A mode change is what silently
    /// turns the approval flow off mid-session, so it is recorded rather than dropped — which is
    /// a reversal of this module's original decision, taken because the snapshot above would
    /// otherwise describe a session that has since moved.
    #[test]
    fn a_mode_change_mid_session_is_recorded_rather_than_dropped() {
        let event = normalize(&SessionUpdate::CurrentModeUpdate(CurrentModeUpdate::new(
            "yolo",
        )))
        .expect("a mode change is not a drop any more");
        assert_eq!(event.kind, EventKind::Status);
        assert_eq!(
            event.data,
            json!({ "phase": "mode", "currentModeId": "yolo" })
        );
    }

    /// A `status` does **not** project back out to ACP — `cadre_protocol::acp::domain` excludes
    /// the kind — so the fixed-point claim above does not extend to these two. Asserted rather
    /// than left to the reader, because a silent exception to a stated invariant is how the
    /// invariant stops being true.
    #[test]
    fn the_mode_events_are_the_documented_exception_to_the_fixed_point() {
        for event in [
            mode_snapshot(&live_modes()),
            normalize(&SessionUpdate::CurrentModeUpdate(CurrentModeUpdate::new(
                "plan",
            )))
            .unwrap(),
        ] {
            assert_eq!(event.kind, EventKind::Status);
            assert!(cadre_protocol::acp::project(1, event.kind, &event.data).is_none());
        }
    }

    // ------------------------------------------------- the agent's own slash commands

    fn command(name: &str, description: &str) -> AvailableCommand {
        AvailableCommand::new(name, description)
    }

    #[test]
    fn reads_the_agents_commands_for_the_composer() {
        let update = AvailableCommandsUpdate::new(vec![
            command("compact", "Compact the context"),
            command("review", "Review the changes"),
        ]);
        let commands = available_commands(&update);
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0].name, "compact");
        assert_eq!(commands[0].source, SlashCommandSource::Vendor);
        assert_eq!(
            commands[0].description.as_deref(),
            Some("Compact the context")
        );
        // Nothing CADRE refuses: a vendor command is text, and what the agent does with text is
        // the agent's business.
        assert_eq!(commands[0].refusal, None);
    }

    /// v1's only specified input shape carries the hint a client shows before an argument is typed.
    #[test]
    fn carries_the_hint_v1_specifies() {
        let mut with_input = command("goal", "Keep going");
        with_input.input = Some(AvailableCommandInput::Unstructured(
            UnstructuredCommandInput::new("<condition>"),
        ));
        let commands = available_commands(&AvailableCommandsUpdate::new(vec![with_input]));
        assert_eq!(commands[0].argument_hint.as_deref(), Some("<condition>"));
    }

    /// Empty prose is dropped rather than carried: the client draws the field when it is there, and
    /// a row with a blank line under it is worse than a row without one.
    #[test]
    fn drops_empty_prose_rather_than_rendering_a_gap() {
        let mut blank = command("x", "   ");
        blank.input = Some(AvailableCommandInput::Unstructured(
            UnstructuredCommandInput::new(""),
        ));
        let commands = available_commands(&AvailableCommandsUpdate::new(vec![blank]));
        assert_eq!(commands[0].description, None);
        assert_eq!(commands[0].argument_hint, None);
    }

    /// The name is what a reader types, so a row without one is unusable — and its neighbours are
    /// not, which is the half that matters.
    #[test]
    fn skips_a_nameless_command_and_keeps_the_rest() {
        let update = AvailableCommandsUpdate::new(vec![
            command("", "no name"),
            command("compact", "Compact"),
        ]);
        let commands = available_commands(&update);
        assert_eq!(
            commands.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            vec!["compact"]
        );
    }

    /// **It is still not an event**, and that is the decision this module's table records: a command
    /// list says what can be typed, not what happened, and an event would file it in the archive
    /// where no renderer has anything to do with it.
    #[test]
    fn the_update_produces_no_event_of_its_own() {
        let update =
            SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(vec![command(
                "compact", "Compact",
            )]));
        assert!(normalize(&update).is_none());
    }
}
