//! One Claude session, over the host's frames.
//!
//! # What it maps, and what it refuses to map
//!
//! Every `event` notification is relayed straight to
//! [`crate::claude::normalize::normalize_claude`] as a `Value`. This module names exactly one
//! JSON-RPC method of its own (`permission`) and treats everything else as opaque — which is the
//! property that keeps a vendor change from becoming a Rust change.
//!
//! # The two ids, and why the caller never sees both
//!
//! A permission has the **JSON-RPC id** the host asked on, and the **tool-use id** the CLI
//! correlates on. `cadred` keys its pending requests by the tool-use id — that is what its
//! `trackPendingRequest` has always used and what the client shows — so the mapping is held here,
//! and `respond_permission` takes the tool-use id and finds the frame id itself.
//!
//! # No deadline, and that is load-bearing
//!
//! An approval may arrive minutes later from another person on another machine. Nothing here
//! expires a pending request: the host holds the SDK promise open and this holds the correlation.
//! the deleted `cadre-claude-sdk` asserted the same property with a paused clock, and the model proceeding on a
//! decision nobody made is the failure that test existed to prevent.
//!
//! # The maps are `std::sync::Mutex`, not tokio's
//!
//! `ClientHandlers`' callbacks are **synchronous** (`Box<dyn Fn(…) + Send + Sync>`), because the
//! client's read pump owns that loop and awaiting inside a handler would deadlock it against the
//! very reply it is waiting to deliver. A `tokio::sync::Mutex` cannot be held across one of those
//! callbacks without `blocking_lock`, which panics when called from a runtime thread — so these are
//! std mutexes, locked briefly and never held across an `.await`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use cadre_protocol::generated::EventKind;
use cadre_protocol::lifecycle::{
    SteerOutcome, INTERRUPTED_TURN_KEY, INTERRUPTED_TURN_STOPPED, INTERRUPTED_TURN_SUPERSEDED,
    STEER_DELIVERED_PHASE, STEER_ID_KEY, STEER_STARTED_TURN_KEY,
};
use serde_json::{json, Value};

use crate::claude::normalize::normalize_claude;
use crate::claude::subagents::SubagentTracker;
use crate::claude::support::{
    agent_question_data, answered_input, asked_questions, ASK_USER_QUESTION,
};
use cadre_adapter::jsonrpc::{ClientHandlers, JsonRpcClient};
use cadre_adapter::queue::EventSink;
use cadre_adapter::types::{
    AdapterError, AgentSession, ApprovalDecider, ApprovalScope, NormalizedEvent,
};

/// Notifications the host sends.
const EVENT: &str = "event";
const CLOSED: &str = "closed";
/// The method the host asks an approval on. Its reply is a response on the same id.
const PERMISSION: &str = "permission";
/// Methods this driver calls. Each is a request, so a refusal is a reported error rather than a
/// silence — which is what makes "no `claude`" reach the reader.
const INPUT: &str = "input";
const CONTROL: &str = "control";
const CLOSE: &str = "close";

/// How long a `control` round trip may take before the host is treated as wedged.
///
/// The deleted control-protocol driver bounded its control requests at 120 s; this restores that
/// bound. Without it a host that stops answering holds a `set_model` or an `interrupt` — and the
/// daemon task awaiting it — for ever. The value is generous because an interrupt waits for the
/// CLI to acknowledge, which can follow a tool call that is still running.
const CONTROL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// The event data the daemon keys a pending approval on.
///
/// `requestId` is the **tool-use id**, not the JSON-RPC id: the daemon's `trackPendingRequest` has
/// always keyed on the tool-use id and the client shows it, so this keeps the wire shape identical
/// to the crate this replaces.
fn permission_request_data(tool_use_id: &str, tool: &str, input: Value) -> Value {
    let mut data = serde_json::Map::new();
    data.insert("requestId".into(), json!(tool_use_id));
    data.insert("tool".into(), json!(tool));
    data.insert("input".into(), input);
    Value::Object(data)
}

/// Normalize one SDK message, with the session's subagents folded in.
///
/// # Why this is not just `normalize_claude`
///
/// It nearly was, and that was a regression. `normalize_claude(&Value)` is the *transcript mirror's*
/// function: it reads the message vocabulary and knows nothing about subagents, so every
/// `system/task_*` frame collapses to a bare `status { phase }` and no event is ever tagged with
/// the agent that produced it. The old driver built a [`SubagentTracker`] over the same stream, and
/// dropping it would leave a subagent's tool calls attributed to its **parent** — which is worse
/// than losing the rows, because it silently rewrites the conversation.
///
/// the deleted `cadre-claude-sdk`'s typed `Message` is what the tracker reads, and it is reached here from the
/// `Value` the host relays, through the same `Inbound::from_value` the crate's own tests use. That
/// keeps the plan's contract — the host relays values, the normalizer does not change — while
/// restoring the half of the old pump that lived above it.
///
/// A frame the typed parse does not model falls back to the plain value path, which is what it
/// always was: a shape neither side knows produces whatever `normalize_claude` makes of it rather
/// than producing nothing.
fn normalize_with_subagents(
    tracker: &mut SubagentTracker,
    message: &Value,
) -> Vec<NormalizedEvent> {
    /*
      `Inbound::from_value`, not `serde_json::from_value`: the crate parses its own frames through a
      discriminating reader (control frames, keep-alives, unmodelled lines), and `Message` is not
      `DeserializeOwned` by design — a bare `from_value` would accept a `control_request` as a
      message. This is the same entry point `subagents.rs`'s own tests use.
    */
    let crate::claude::wire::Inbound::Message(typed) =
        crate::claude::wire::Inbound::from_value(message.clone())
    else {
        return normalize_claude(message);
    };
    let mut events = match &typed {
        crate::claude::wire::Message::System(system) => tracker
            .observe(system)
            .unwrap_or_else(|| normalize_claude(message)),
        _ => normalize_claude(message),
    };
    tracker.tag(&typed, &mut events);
    events
}

/// Record the session id a `system/init` names. Any other frame is ignored.
///
/// The CLI states its id on every turn's `init`, and it is the one authority on what the transcript
/// is called. The daemon names a fresh session (`sessionId` in the start frame), so normally this
/// confirms what [`ClaudeHostSession::expect_native_id`] already said; when it does not — a host or
/// CLI that ignored the name, a fork with no name — this is the only way the daemon learns it (#1476).
fn observe_native_id(slot: &Mutex<Option<String>>, message: &Value) {
    if message.get("type").and_then(Value::as_str) != Some("system")
        || message.get("subtype").and_then(Value::as_str) != Some("init")
    {
        return;
    }
    let Some(id) = message
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return;
    };
    *slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(id.to_owned());
}

/// The permission modes under which the CLI answers tool permissions **itself**.
///
/// `bypassPermissions` skips the gate for every tool; `acceptEdits` skips it for the file-editing
/// ones, which are the tools CADRE most wants a human on. Both mean a `canUseTool` frame that never
/// arrives, which is indistinguishable from a session where nothing needed approval — so both are
/// reported. `auto` lets the CLI's own classifier approve tool calls, so it answers for itself too.
///
/// **`default` and `plan` are absent deliberately: neither runs a tool without asking.** So is
/// `dontAsk`, which turns what would have been a prompt into a *denial* rather than an approval —
/// the report exists for approvals CADRE did not see, and a denial is not one.
///
/// This is a **closed** list, matching the crate this restores rather than a denylist of asking
/// modes. The distinction is not academic: a denylist would also report a mode a *newer* build
/// invents, which sounds safer and is not — it would cry wolf on an ordinary session, and a warning
/// that fires on ordinary sessions is one readers learn to skip. The weekly drift job is what
/// notices a genuinely new mode, which is the mechanism that can tell the two apart.
const UNGATED_PERMISSION_MODES: &[&str] = &["bypassPermissions", "acceptEdits", "auto"];

/// Say so when the CLI resolved a mode that answers permissions itself.
///
/// **This is a security report, and it was missing.** The deleted Rust driver emitted it from
/// `Event::PermissionGateDisabled`, read off the same `system/init` frame this inspects — the whole
/// reason that event existed is that *a gate which never fires is indistinguishable from a session
/// where no tool needed one*, which is the one thing a security control may not be. Losing it in
/// the port would have left a `bypassPermissions` session looking exactly like an ordinary one.
///
/// Read off `permissionMode` on `system/init` — the mode the CLI **resolved**, never the one
/// requested — because a managed policy can set it whatever flags CADRE passes.
///
/// An `error`, not a status, matching the crate this replaces: a reader has to be able to find it.
///
/// # Why a closed list rather than "anything that is not an asking mode"
///
/// The first cut of this function was a denylist, and it came from the wrong constant: the deleted
/// crate had **two** lists, `ASKING_PERMISSION_MODES` for its `cliArgs` flag check and
/// `UNGATED_PERMISSION_MODES` for this one. Lifting the first for this job made an unknown mode —
/// one a newer build invents — read as *ungated*, so a vendor adding a mode would have produced a
/// false warning on an ordinary session. A warning that fires on ordinary sessions is one readers
/// learn to skip. This uses the crate's own closed list. (Raised by an independent review, which
/// read the vendor's permission docs and reached the same conclusion by a different route.)
///
/// # Except when CADRE asked for it (#1417)
///
/// No-approval mode launches the CLI in `bypassPermissions` on purpose, and the CLI reports it on
/// every turn's `system/init`. Reporting that as a security error would put a red row on every turn
/// of exactly the sessions whose noise #1417 removed. `cadre_bypassed` is [`VendorBypass::active`]:
/// the warning stays for a bypass CADRE did not ask for — and for `acceptEdits` / `auto` always.
fn gate_disabled_report(
    message: &Value,
    cadre_bypassed: bool,
    cadre_auto: bool,
) -> Option<NormalizedEvent> {
    /*
      **The discriminator is checked first, and it is not belt-and-braces.** This runs on every
      relayed message, not only on `system/init`, so without it any frame that happened to carry a
      `permissionMode` field — an assistant message, a shape a newer build adds — could raise a
      security warning about a session that is fine. Reading only the field was the first cut's
      mistake. (Raised by an independent review.)
    */
    if message.get("type").and_then(Value::as_str) != Some("system")
        || message.get("subtype").and_then(Value::as_str) != Some("init")
    {
        return None;
    }
    let mode = message.get("permissionMode").and_then(Value::as_str)?;
    // "Approve for me" asks for `auto` on purpose (owner, 2026-10-24), as no-approval mode asks for
    // the bypass: reporting it would put a red row on every turn of the mode the person chose.
    if !UNGATED_PERMISSION_MODES.contains(&mode)
        || (cadre_bypassed && mode == BYPASS)
        || (cadre_auto && mode == AUTO)
    {
        return None;
    }
    Some(NormalizedEvent::new(
        EventKind::Error,
        json!({ "message": format!(
            "this Claude session resolved permission mode {mode}, so {}",
            ungated_consequence(mode)
        )}),
    ))
}

/// What a reader loses under one ungated mode, said precisely.
///
/// **The deleted crate said "CADRE cannot gate them" for all three, and that overstates two of
/// them** — carried over faithfully at first, then corrected here. An independent review caught it:
/// `acceptEdits` auto-approves *file edits* while other tools still reach `canUseTool`, so a reader
/// told the gate is gone would mis-read what they were looking at. A security message that
/// overstates is one a reader learns to discount, which costs exactly the session it was written
/// for. The imprecision is now per-mode rather than a blanket sentence.
fn ungated_consequence(mode: &str) -> &'static str {
    match mode {
        "bypassPermissions" => "the CLI approves every tool call itself and CADRE cannot gate them",
        "acceptEdits" => {
            "the CLI approves file edits itself — the tools CADRE most wants a human on — while \
             other tools still reach CADRE's gate"
        }
        // The classifier's `auto`, and the arm a newer ungated mode would land in. Deliberately
        // general: naming behaviour this build has not measured would be the same overstatement in
        // the other direction.
        _ => "the CLI approves tool calls itself and CADRE may not be able to gate them",
    }
}

/// **Which `result` belongs to a turn this session was asked to interrupt** (#1372; Codex's twin is
/// #646).
///
/// "Send now" on a queued message interrupts and then sends. The daemon settles the interrupted turn
/// as `cancelled` the moment [`AgentSession::interrupt`] returns and opens the new round, but the CLI
/// writes the interrupted turn's `result` *after* it acknowledges the interrupt — ten seconds later
/// in spike run 5, while it killed a tool. If that `result` settles anything, it settles the new
/// round.
///
/// # Mark, do not drop
///
/// #1397 dropped that `result` here once a `send` had followed the interrupt. That left two races,
/// both because this session cannot see when the daemon opens the new round:
///
/// - **Race A.** The daemon logs the new `user_message` (the round opens), may change the reasoning
///   effort (a control round trip), and only then calls `send`. A `result` landing in between was
///   relayed, and ended the new round as `cancelled`.
/// - **Race B.** A turn that finished on its own just as it was interrupted writes a *success*. Only
///   an aborted `result` was dropped, so this one ended the new round as finished.
///
/// So every event made from an interrupted turn's `result` carries [`INTERRUPTED_TURN_KEY`], with
/// what this session knows for certain: [`INTERRUPTED_TURN_SUPERSEDED`] when a later message has
/// been accepted since the interrupt (the daemon logged it first, so its round is open), else
/// [`INTERRUPTED_TURN_STOPPED`], and the daemon decides from its own rounds. That keeps a plain Stop
/// working: a killed tool's late `tool_result` puts the session back to `running`, and this `result`
/// is what settles it again.
///
/// # Which turn: the uuid the CLI echoes
///
/// Every `send` carries a fresh uuid, and the CLI echoes it on that turn's `result` as
/// `user_message_uuid` / `user_message_uuids` (measured on `claude 2.1.280`, an aborted and a
/// successful turn alike). An interrupt records every message still waiting on its `result` — more
/// than one when a message was sent into a running turn. A `result` that names one of those, and no
/// message sent after the interrupt, is the interrupted turn's, whatever its subtype.
///
/// A `result` with no uuid (an older CLI, or a turn the CLI started by itself) falls back to what
/// #1397 did: an *aborted* `result` after an interrupt was requested is the interrupted turn's.
/// That fallback cannot tell a natural finish apart (Race B), nor two interrupted turns apart.
#[derive(Debug, Default)]
struct Turns(Mutex<TurnState>);

/// How many uuids [`Turns`] remembers per list **until the CLI has echoed one**: a memory bound for a
/// CLI that never echoes, whose entries no `result` retires. Once a `result` has carried a uuid,
/// every entry is retired by the `result` that names it and nothing is evicted, because an entry
/// evicted while its turn still runs would lose that turn's mark (the review's third pass).
const MAX_TRACKED_TURNS: usize = 256;

#[derive(Debug, Default)]
struct TurnState {
    /// The uuids of messages sent whose `result` has not arrived, oldest first.
    open: Vec<String>,
    /// Messages that were open when an interrupt was requested, whose `result` has not arrived.
    interrupted: Vec<Interrupted>,
    /// For a `result` with no uuid: an interrupt was requested and no `result` has arrived since…
    abort_pending: bool,
    /// …and a message has been sent since that interrupt.
    sent_since_interrupt: bool,
    /// A `result` has carried a uuid, so this CLI echoes them and the lists need no bound.
    echoes: bool,
}

#[derive(Debug)]
struct Interrupted {
    uuid: String,
    /// The first message sent after this one was interrupted. Recorded at the send rather than read
    /// off `open` when the `result` comes, because a later interrupt makes that message an
    /// interrupted one too, and the fact that it superseded this one must survive that (the
    /// independent review's second pass).
    superseded_by: Option<String>,
}

/// Keep the newest [`MAX_TRACKED_TURNS`] of `list`, unless the CLI echoes uuids.
fn bounded<T>(list: &mut Vec<T>, echoes: bool) {
    if !echoes && list.len() > MAX_TRACKED_TURNS {
        list.drain(..list.len() - MAX_TRACKED_TURNS);
    }
}

impl Turns {
    fn with<T>(&self, f: impl FnOnce(&mut TurnState) -> T) -> T {
        f(&mut self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    /// A message is going to the CLI under `uuid`: it supersedes every interrupted turn not yet
    /// superseded. Recorded before the request, because a `result` can arrive before the host's reply
    /// does. Returns what [`Self::unsent`] needs to undo it.
    fn sending(&self, uuid: &str) -> bool {
        self.with(|state| {
            state.open.push(uuid.to_string());
            bounded(&mut state.open, state.echoes);
            for turn in &mut state.interrupted {
                turn.superseded_by.get_or_insert_with(|| uuid.to_string());
            }
            std::mem::replace(&mut state.sent_since_interrupt, true)
        })
    }

    /// The turns this session started that are still waiting on their `result` — what a steer
    /// can join. Empty means nothing is running.
    fn running(&self) -> Vec<String> {
        self.with(|state| state.open.clone())
    }

    /// A steer was read. If every turn it could have joined had already ended, the CLI took it as a
    /// new turn's prompt: it is tracked like a sent message so that turn's `result` retires it, and
    /// `true` says so.
    fn steer_landed(&self, uuid: &str, joins: &[String]) -> bool {
        self.with(|state| {
            let started = !state.open.iter().any(|open| joins.contains(open));
            if started {
                state.open.push(uuid.to_string());
            }
            started
        })
    }

    /// The send of `uuid` was refused, so it opened no turn and superseded nothing.
    fn unsent(&self, uuid: &str, sent_since_interrupt: bool) {
        self.with(|state| {
            state.open.retain(|open| open != uuid);
            for turn in &mut state.interrupted {
                if turn.superseded_by.as_deref() == Some(uuid) {
                    turn.superseded_by = None;
                }
            }
            state.sent_since_interrupt = sent_since_interrupt;
        });
    }

    /// An interrupt is being requested; every message still waiting on its `result` is interrupted.
    /// Recorded before the request, because the `result` can beat the acknowledgement. If the
    /// interrupt is refused, the daemon has confirmed nothing, so it still lets a `stopped` `result`
    /// settle the turn.
    fn interrupting(&self) {
        self.with(|state| {
            for open in &state.open {
                if !state.interrupted.iter().any(|turn| &turn.uuid == open) {
                    state.interrupted.push(Interrupted {
                        uuid: open.clone(),
                        superseded_by: None,
                    });
                }
            }
            bounded(&mut state.interrupted, state.echoes);
            state.abort_pending = true;
            state.sent_since_interrupt = false;
        });
    }

    /// The mark `message` gets, if it is the `result` of a turn an interrupt was requested for. Any
    /// `result` retires the messages it answers.
    fn mark_for(&self, message: &Value) -> Option<&'static str> {
        if message.get("type").and_then(Value::as_str) != Some("result") {
            return None;
        }
        let mut uuids: Vec<&str> = message
            .get("user_message_uuids")
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if let Some(uuid) = message.get("user_message_uuid").and_then(Value::as_str) {
            uuids.push(uuid);
        }
        let level = |superseded: bool| {
            if superseded {
                INTERRUPTED_TURN_SUPERSEDED
            } else {
                INTERRUPTED_TURN_STOPPED
            }
        };
        self.with(|state| {
            let aborted = std::mem::take(&mut state.abort_pending);
            if uuids.is_empty() {
                // Nothing to correlate on: an older CLI, or a turn the CLI started by itself. The
                // uuids recorded are left alone — this `result` answers none of them, and the turns
                // they name may still report.
                return (aborted && crate::claude::normalize::is_interrupted_result(message))
                    .then(|| level(state.sent_since_interrupt));
            }
            state.echoes = true;
            let answers = |uuid: &str| uuids.contains(&uuid);
            let interrupted = |uuid: &str| state.interrupted.iter().any(|turn| turn.uuid == uuid);
            // A `result` that consumed a message nobody interrupted ends that message's turn — even
            // if the CLI folded an interrupted one into it.
            let live = state.open.iter().any(|o| answers(o) && !interrupted(o));
            let answered: Vec<&Interrupted> = state
                .interrupted
                .iter()
                .filter(|turn| answers(&turn.uuid))
                .collect();
            // Superseded only if every turn it answers was: a `result` that folded in a turn no later
            // message replaced may be the one thing left to end that turn (the review's third pass).
            let mark = (!live && !answered.is_empty())
                .then(|| level(answered.iter().all(|turn| turn.superseded_by.is_some())));
            state.open.retain(|uuid| !answers(uuid));
            state.interrupted.retain(|turn| !answers(&turn.uuid));
            mark
        })
    }
}

/// The `system/init` capability that gates steering (#1443).
///
/// `interrupt_receipt_v1` is the contract that names per-uuid `cancel_async_message` as how a
/// wrapper withdraws a message it sent into a running turn, and a CLI that has it echoes the uuid
/// on each turn's `result` (claude 2.1.280 advertises it, and both were measured). A CLI without it
/// cannot steer here: no half-capability mode — its messages wait for the turn boundary.
const STEER_CAPABILITY: &str = "interrupt_receipt_v1";

/// Messages sent into a running turn as steers, until the CLI reads them (#1443).
///
/// The host runs `claude --replay-user-messages`, so the CLI echoes every user message it reads,
/// with `isReplay: true` and our uuid, **at the moment it reads it** — for a steer, at the next
/// tool-call gap. That echo is turned into a [`STEER_DELIVERED_PHASE`] status naming the daemon's
/// id; every other replay (the prompt that started a turn) is dropped, because the daemon logged
/// that message itself before sending it.
#[derive(Debug, Default)]
struct Steers {
    /// The CLI advertised [`STEER_CAPABILITY`] on `system/init`.
    capable: AtomicBool,
    /// uuid sent to the CLI → the steer, for steers the CLI has not read.
    pending: Mutex<HashMap<String, PendingSteer>>,
    /// Held across a whole `steer` submission, an `unsteer` and an `interrupt`, so a Stop cannot
    /// withdraw "everything" while a steer is between its check and its write and then have that
    /// steer land after the Stop as a new turn (independent review).
    gate: tokio::sync::Mutex<()>,
}

/// One steer the CLI has not read.
#[derive(Debug)]
struct PendingSteer {
    /// The daemon's id for it.
    steer_id: String,
    /// The turns that were running when it was sent. It joins one of them only if one is still
    /// running when the CLI reads it; any other open turn is a later prompt it did not join
    /// (independent review: a flushed message after the steered turn ended).
    joins: Vec<String>,
}

impl Steers {
    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<String, PendingSteer>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Read the capability off `system/init`; any other frame is ignored.
    fn observe_init(&self, message: &Value) {
        if message.get("type").and_then(Value::as_str) != Some("system")
            || message.get("subtype").and_then(Value::as_str) != Some("init")
        {
            return;
        }
        let capable = message
            .get("capabilities")
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|c| c.as_str() == Some(STEER_CAPABILITY)));
        self.capable.store(capable, Ordering::SeqCst);
    }

    /// What one replayed user message becomes: a delivery when it is a steer, else nothing.
    fn replayed(&self, message: &Value, turns: &Turns) -> Option<NormalizedEvent> {
        let uuid = message.get("uuid").and_then(Value::as_str)?;
        let PendingSteer { steer_id, joins } = self.pending().remove(uuid)?;
        let started_turn = turns.steer_landed(uuid, &joins);
        Some(NormalizedEvent::new(
            EventKind::Status,
            json!({
                "phase": STEER_DELIVERED_PHASE,
                STEER_ID_KEY: steer_id,
                STEER_STARTED_TURN_KEY: started_turn,
            }),
        ))
    }
}

/// Mark `event` as made from an interrupted turn's `result`. See [`Turns`].
fn mark_interrupted_turn(mut event: NormalizedEvent, mark: &str) -> NormalizedEvent {
    if let Some(data) = event.data.as_object_mut() {
        data.insert(INTERRUPTED_TURN_KEY.into(), Value::String(mark.into()));
    }
    event
}

/// The CLI's own name for "approve every tool call without asking".
pub(super) const BYPASS: &str = "bypassPermissions";
/// The CLI's own reviewer mode, which CADRE's "Approve for me" asks for.
pub(super) const AUTO: &str = "auto";

/// Whether the CLI, rather than CADRE's gate, is skipping approvals for this session (#1417).
///
/// Two facts, because the CLI only lets a session **enter** `bypassPermissions` if it was
/// launched in it ("the session was not launched with --dangerously-skip-permissions", measured on
/// `claude 2.1.280`), while any session can leave it.
#[derive(Debug, Default)]
pub struct VendorBypass {
    /// Launched in `bypassPermissions`, per the host's own reply — which says `default` when the
    /// host refused the bypass as root. Never set from what was merely *requested*.
    available: AtomicBool,
    /// The CLI was last told `bypassPermissions` and has not been told otherwise since.
    active: AtomicBool,
    /// CADRE asked for the CLI's `auto` mode ("Approve for me"): launched in it, or last told it.
    auto: AtomicBool,
}

impl VendorBypass {
    /// Record the mode the session was launched in.
    ///
    /// `reported` is the host's `permissionMode` field: a string or `null` from a host that says,
    /// `None` from one that predates the field. **A host that does not say is taken at the mode
    /// requested**, not at "asking": an older host forwards `bypassPermissions` to the SDK all the
    /// same, and reading it as asking would let a later switch back to asking send the CLI nothing.
    /// Over-assuming the bypass costs one redundant `default`; under-assuming it leaves the CLI
    /// approving by itself. (Raised by an independent review.)
    pub fn launched_in(&self, requested: Option<&str>, reported: Option<&Value>) {
        let mode = match reported {
            Some(value) => value.as_str(),
            None => requested,
        };
        let bypass = mode == Some(BYPASS);
        self.available.store(bypass, Ordering::SeqCst);
        self.active.store(bypass, Ordering::SeqCst);
        // What CADRE *asked* for, which is what the report below has to tell apart from a mode the
        // CLI resolved on its own.
        self.auto.store(requested == Some(AUTO), Ordering::SeqCst);
    }

    /// CADRE put this session in the CLI's `auto` mode.
    #[must_use]
    pub fn auto(&self) -> bool {
        self.auto.load(Ordering::SeqCst)
    }

    #[must_use]
    pub fn active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
}

pub struct ClaudeHostSession {
    client: Arc<JsonRpcClient>,
    vendor_exit: tokio::sync::watch::Receiver<bool>,
    /// See [`VendorBypass`]. Shared with the handlers, which read it for `gate_disabled_report`.
    bypass: Arc<VendorBypass>,
    /// Tool-use id → the JSON-RPC id the host is waiting on. See the module header.
    pending: Arc<Mutex<HashMap<String, Value>>>,
    /// The questions this session has asked, for `answer_question`, keyed by tool-use id.
    questions: Arc<Mutex<HashMap<String, crate::claude::support::AskedQuestions>>>,
    /// The `claude` this session drives, for the model catalog key.
    executable: String,
    /// Which turns are open and which were interrupted, so their `result` can be marked. See
    /// [`Turns`].
    turns: Arc<Turns>,
    /// Steers the CLI has not read yet, and whether it can take any. See [`Steers`].
    steers: Arc<Steers>,
    /// The id the CLI files this session's transcript under. See [`Self::vendor_session_id`].
    native_id: Arc<Mutex<Option<String>>>,
    // **No sink of its own.** It held one "so the event stream stays open for the session's
    // lifetime", and that was a cycle: the daemon holds the session until the stream ends, so the
    // stream could not end until the session was dropped, and the session was not dropped until
    // the stream ended. Shutdown with a live Claude chat hung for ever, and a host that died on its
    // own left the chat reading `running`. The handlers own the sinks now, and they are dropped
    // when the transport ends - on `stop`, which kills the host, or when the host exits - which is
    // exactly when the stream should end. The Codex app-server session has always worked this way.
}

impl std::fmt::Debug for ClaudeHostSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeHostSession")
            .field("executable", &self.executable)
            .finish()
    }
}

impl ClaudeHostSession {
    /// Build the session and the handler half the client needs.
    ///
    /// Returned together because the handlers close over the session's own maps: constructing them
    /// apart would mean handing that state out and back, which is how a handler ends up holding a
    /// different map from the session it answers for.
    ///
    /// `session_mcp` is the set of server names **CADRE** supplied, which is what lets an
    /// `mcp_status` say which servers are the session's and which the CLI brought. That stamping
    /// lived in the old adapter's pump and was dropped when this driver was written; a roster with
    /// no `origin` reads to a client as "we do not know where these came from", which is a
    /// different and false statement about servers we named ourselves.
    #[must_use]
    pub fn new(
        client: Arc<JsonRpcClient>,
        sink: EventSink,
        executable: String,
        session_mcp: Arc<std::collections::BTreeSet<String>>,
    ) -> (Self, ClientHandlers) {
        let pending: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
        let questions: Arc<Mutex<HashMap<String, crate::claude::support::AskedQuestions>>> =
            Arc::default();

        let event_sink = sink.clone();
        let permission_sink = sink.clone();
        let on_question = Arc::clone(&questions);
        let on_permission = Arc::clone(&pending);
        let mcp_names = Arc::clone(&session_mcp);
        /*
          The subagent tracker is stateful across a session's whole stream — a `task_progress` names
          the task and nothing else, so a snapshot needs what the `task_started` said. A `Mutex`
          because the handler is a plain `Fn`: the client owns one closure and calls it from its read
          pump, and there is no `&mut self` to hang state on.
        */
        let subagents: Arc<Mutex<SubagentTracker>> = Arc::default();
        // Context occupancy, read across a turn's frames and reported on its `result` (#1383).
        let context_usage: Arc<Mutex<crate::claude::usage::ContextUsage>> = Arc::default();
        let turns: Arc<Turns> = Arc::default();
        let on_result = Arc::clone(&turns);
        let bypass: Arc<VendorBypass> = Arc::default();
        let on_init = Arc::clone(&bypass);
        let steers: Arc<Steers> = Arc::default();
        let on_steers = Arc::clone(&steers);
        let native_id: Arc<Mutex<Option<String>>> = Arc::default();
        let on_native_id = Arc::clone(&native_id);
        let (vendor_exited, vendor_exit) = tokio::sync::watch::channel(false);

        let handlers = ClientHandlers {
            /*
              Relayed verbatim, and that is the whole contract. `normalize_claude` is the same
              function the transcript mirror calls, so a live session and a replayed file cannot
              come to disagree about what a message means — and a shape neither knows is dropped
              there rather than crashing here.
            */
            on_notification: Box::new(move |method, params| match method {
                EVENT => {
                    if let Some(message) = params.get("message") {
                        on_steers.observe_init(message);
                        observe_native_id(&on_native_id, message);
                        /*
                          **A replayed user message is never conversation** (#1443): the daemon
                          logged it before sending. A steer's echo is the one exception, and becomes
                          the delivery that tells the daemon where it landed. See [`Steers`].
                        */
                        if message.get("isReplay").and_then(Value::as_bool) == Some(true) {
                            if let Some(delivered) = on_steers.replayed(message, &on_result) {
                                event_sink.push(delivered);
                            }
                            return;
                        }
                        // Every event this frame makes carries the mark, so the daemon keeps or
                        // drops the frame whole. See [`Turns`].
                        let mark = on_result.mark_for(message);
                        let push = |event: NormalizedEvent| {
                            event_sink.push(match mark {
                                Some(mark) => mark_interrupted_turn(event, mark),
                                None => event,
                            });
                        };
                        /*
                          The security report first, and outside the tracker: it is decided from
                          `system/init` alone, and the events below are the conversation. Emitted
                          before them so a reader scrolling the session meets the warning where the
                          session starts rather than after its first turn.
                        */
                        if let Some(report) =
                            gate_disabled_report(message, on_init.active(), on_init.auto())
                        {
                            push(report);
                        }
                        let mut tracker = subagents
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        for event in normalize_with_subagents(&mut tracker, message) {
                            push(crate::claude::support::stamp_mcp_origin(event, &mcp_names));
                        }
                        // After the frame's own events, so a turn's reading follows its `result`.
                        let reading = context_usage
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .observe(message);
                        if let Some(reading) = reading {
                            push(reading);
                        }
                    }
                }
                "writer_exit" => {
                    if params.get("observed").and_then(Value::as_bool) == Some(true) {
                        vendor_exited.send_replace(true);
                    }
                }
                CLOSED => {
                    let reason = params
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("the session ended");
                    // An `error`, not a status: a session that ended for a reason the reader can
                    // act on must not look like one that finished its work.
                    event_sink.emit(EventKind::Error, json!({ "message": reason }));
                }
                // Not a method this build knows. Ignored rather than fatal, the same rule the
                // vendor's own message vocabulary follows.
                _ => {}
            }),
            on_server_request: Box::new(move |id, method, params| {
                if method != PERMISSION {
                    // Not answered, and deliberately: the client's own `respond` is the only way to
                    // reply, and inventing one here for a method this build does not model would be
                    // answering on behalf of something that never asked us.
                    return;
                }
                let tool_use_id = params
                    .get("toolUseId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let tool = params
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let input = params.get("input").cloned().unwrap_or(Value::Null);

                /*
                  **A question, or a permission?** The one tool the vendor answers through this
                  channel that is not asking for permission. Told apart by name, as the crate this
                  replaces did: `requiresUserInteraction` is a hint about the control, not a
                  statement about the payload's shape.

                  A question CADRE cannot render degrades to an ordinary permission request rather
                  than becoming an ask nobody can answer — the same fallback the old adapter made,
                  and for the same reason: emitting only an error left the tool call open forever
                  with no command able to retire it.
                */
                if tool == ASK_USER_QUESTION {
                    if let Ok(asked) = asked_questions(&input) {
                        let data = agent_question_data(&tool_use_id, &asked);
                        on_question
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(tool_use_id.clone(), asked);
                        on_permission
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(tool_use_id, id.clone());
                        permission_sink.emit(EventKind::AgentQuestion, data);
                        return;
                    }
                    permission_sink.emit(
                        EventKind::Error,
                        json!({ "message": "this session asked a question CADRE cannot render, so \
                             it is offered as an ordinary permission request — denying it refuses \
                             the tool call" }),
                    );
                }

                on_permission
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(tool_use_id.clone(), id.clone());
                permission_sink.emit(
                    EventKind::PermissionRequest,
                    permission_request_data(&tool_use_id, &tool, input),
                );
            }),
        };

        (
            Self {
                client,
                vendor_exit,
                pending,
                questions,
                executable,
                turns,
                bypass,
                steers,
                native_id,
            },
            handlers,
        )
    }

    /// What the spawn says the transcript will be called, before the CLI has said anything.
    ///
    /// Set by the adapter right after construction, so the daemon can claim the id from the moment
    /// `start` returns rather than from the first turn. A `system/init` that names another id wins.
    pub fn expect_native_id(&self, id: Option<String>) {
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            let mut slot = self
                .native_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.get_or_insert(id);
        }
    }

    /// Whether the CLI is skipping approvals; see [`VendorBypass`]. Set by the adapter off the
    /// host's `start` reply, before the session is handed to anybody.
    #[must_use]
    pub fn vendor_bypass(&self) -> &VendorBypass {
        &self.bypass
    }

    /// One `control` round trip, bounded by [`CONTROL_TIMEOUT`].
    ///
    /// The error names the subtype that went unanswered, so a reader can tell a wedged `interrupt`
    /// from a wedged `setModel`. On timeout the request future is dropped, which removes its entry
    /// from the client's pending map; a reply that arrives later finds nothing waiting.
    ///
    /// **A host-side refusal is an error here, once, for every control.** The host reports a control
    /// this build does not know as `{ok: false, unsupported: true}` rather than as a JSON-RPC error,
    /// so a caller that only looked at `?` would take a refused rebind or interrupt for a success.
    /// An independent review caught exactly that: the flag was checked in `set_model` alone, while
    /// the host sets it for all three. `what` names the capability for the message, so the operator
    /// reads what did not happen rather than a bare "unsupported".
    async fn control(
        &self,
        subtype: &str,
        params: Value,
        what: &str,
    ) -> Result<Value, AdapterError> {
        let outcome =
            match tokio::time::timeout(CONTROL_TIMEOUT, self.client.request(CONTROL, params)).await
            {
                Ok(outcome) => outcome.map_err(AdapterError::Other)?,
                Err(_) => {
                    return Err(AdapterError::Other(format!(
                        "the Claude host did not answer the {subtype} control within {} s",
                        CONTROL_TIMEOUT.as_secs()
                    )))
                }
            };
        if outcome.get("unsupported").and_then(Value::as_bool) == Some(true) {
            // The host's own sentence when it has one (it carries the vendor's wording), else ours.
            let reason = outcome
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("this claude build does not support it");
            return Err(AdapterError::Other(format!(
                "this claude build cannot {what} mid-session — {reason}"
            )));
        }
        Ok(outcome)
    }

    async fn send_input(&self, mut input: Value) -> Result<(), AdapterError> {
        // A fresh uuid per message, which the CLI echoes on the `result` of the turn it starts — the
        // one way to tell an interrupted turn's late `result` from this turn's. Recorded before the
        // request, because a `result` can arrive before the host's reply does; undone if the host
        // refuses, since then there is no new turn. See [`Turns`].
        let uuid = uuid::Uuid::new_v4().to_string();
        input["uuid"] = json!(uuid);
        let previous = self.turns.sending(&uuid);
        let refused = match self.client.request(INPUT, input).await {
            Err(err) => err,
            /*
              **A host that answers but does not take the message refused it too.** The host replies
              `{accepted: false, reason}` to input for a session that has ended, as a successful
              JSON-RPC result, and this used to read any result as delivered — so the daemon
              recorded a turn the CLI never received. (Raised by an independent review.)
            */
            Ok(reply) if reply.get("accepted").and_then(Value::as_bool) == Some(false) => reply
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("the Claude host did not accept the message")
                .to_string(),
            Ok(_) => return Ok(()),
        };
        self.turns.unsent(&uuid, previous);
        Err(AdapterError::Other(refused))
    }

    /// The executable this session drives — the model catalog's key.
    #[must_use]
    pub fn executable(&self) -> &str {
        &self.executable
    }
}

#[async_trait]
impl AgentSession for ClaudeHostSession {
    /// **The id the transcript is filed under (#1476).** Missing from this driver since the port to
    /// the SDK host, so the daemon never knew which file was its own chat's: it could not claim it
    /// from discovery (the chat was listed twice), could not file its `artifact` row, and a history
    /// read or a provider switch found no transcript.
    fn vendor_session_id(&self) -> Option<String> {
        self.native_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn send(&self, text: &str) -> Result<(), AdapterError> {
        self.send_input(json!({ "text": text })).await
    }

    async fn send_pngs(&self, text: &str, images: &[&[u8]]) -> Result<(), AdapterError> {
        use base64::Engine as _;
        if text.len() > 65_536 || images.is_empty() || images.len() > 4 {
            return Err(AdapterError::BadRequest(
                "vision input exceeds its bounds".into(),
            ));
        }
        let mut total = 0usize;
        for bytes in images {
            total = total.saturating_add(bytes.len());
            if bytes.len() < 24
                || bytes.len() > 2 * 1024 * 1024
                || total > 4 * 1024 * 1024
                || &bytes[..8] != b"\x89PNG\r\n\x1a\n"
                || &bytes[8..16] != b"\0\0\0\rIHDR"
            {
                return Err(AdapterError::BadRequest(
                    "vision input requires bounded PNG bytes".into(),
                ));
            }
            let width = u32::from_be_bytes(bytes[16..20].try_into().expect("four bytes"));
            let height = u32::from_be_bytes(bytes[20..24].try_into().expect("four bytes"));
            if width == 0
                || height == 0
                || width > 8192
                || height > 8192
                || u64::from(width) * u64::from(height) > 16_777_216
            {
                return Err(AdapterError::BadRequest(
                    "PNG dimensions exceed vision bounds".into(),
                ));
            }
        }
        let images: Vec<String> = images
            .iter()
            .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes))
            .collect();
        self.send_input(json!({ "text": text, "images": images }))
            .await
    }

    async fn respond_permission(
        &self,
        request_id: &str,
        allow: bool,
        scope: ApprovalScope,
        _by: Option<&ApprovalDecider>,
    ) -> Result<(), AdapterError> {
        /*
          `request_id` is the **tool-use id** — what the daemon keys on and what its client shows —
          and the frame id is looked up from it. Answering a request nobody waits on is a refusal
          rather than a panic: a duplicate or late decision is a race the daemon can cause (an
          approval arriving just as the session ends), and it must be reported.
        */
        let frame_id = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(request_id);
        let Some(frame_id) = frame_id else {
            return Err(AdapterError::Other(format!(
                "no pending approval for {request_id}: it was already answered, or the session ended"
            )));
        };
        self.questions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(request_id);
        /*
          `scope: session` sends `"session"` and nothing else: the host holds the CLI's own suggested
          rules and passes them to the SDK when the answer asks for them. Sending CADRE's own guess
          would be inventing a rule the vendor never offered, which is how a remembered decision
          stops matching the tool it was meant to cover.

          Written as a literal rather than serializing `ApprovalScope`, which is a CADRE type with no
          serde derive: the wire spelling of this protocol is the host's, and making a protocol enum
          serialize just to spell two words would couple the two types for no gain.
        */
        let scope_word = match scope {
            ApprovalScope::Once => "once",
            ApprovalScope::Session => "session",
        };
        let body = if allow {
            json!({ "allow": true, "scope": scope_word })
        } else {
            json!({ "allow": false, "message": "denied by the operator" })
        };
        self.client.respond(&frame_id, body);
        Ok(())
    }

    async fn answer_question(
        &self,
        request_id: &str,
        answer: &cadre_adapter::contract::QuestionAnswer<'_>,
    ) -> Result<(), AdapterError> {
        let asked = self
            .questions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(request_id);
        let Some(asked) = asked else {
            return Err(AdapterError::Other(format!(
                "no pending question for {request_id}"
            )));
        };
        let frame_id = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(request_id);
        let Some(frame_id) = frame_id else {
            return Err(AdapterError::Other(format!(
                "the question {request_id} has no open request"
            )));
        };
        let updated = answered_input(&asked.input, &asked, answer);
        self.client
            .respond(&frame_id, json!({ "allow": true, "updatedInput": updated }));
        Ok(())
    }

    async fn set_model(&self, model: &str) -> Result<(), AdapterError> {
        self.control(
            "setModel",
            json!({ "control": "setModel", "value": model }),
            "change model",
        )
        .await?;
        Ok(())
    }

    async fn set_permission_mode(&self, mode: &str) -> Result<(), AdapterError> {
        /*
          **Into the bypass is recorded before the round trip, and stays recorded if it fails.** A
          control that timed out may still have been applied (a late reply is discarded), and a
          bypass CADRE believes absent is one a later switch back to asking would not undo. Out of
          it is recorded only once the CLI said yes. (Raised by an independent review.)
        */
        if mode == BYPASS {
            self.bypass.active.store(true, Ordering::SeqCst);
        }
        self.control(
            "setPermissionMode",
            json!({ "control": "setPermissionMode", "value": mode }),
            "change permission mode",
        )
        .await?;
        if mode != BYPASS {
            self.bypass.active.store(false, Ordering::SeqCst);
        }
        self.bypass.auto.store(mode == AUTO, Ordering::SeqCst);
        Ok(())
    }

    /// No-approval mode on a live session (#1417).
    ///
    /// **Off** takes the CLI out of its bypass, and an `Err` refuses the switch: approvals a person
    /// turned back on must reach a person. **On** puts it in the bypass only where the CLI allows
    /// it — a session launched in it. Elsewhere the CLI stays asking and CADRE's gate answers for
    /// it; that is a fallback, not a failure, so it succeeds.
    async fn set_approvals_bypassed(&self, bypassed: bool) -> Result<(), AdapterError> {
        if bypassed {
            if self.bypass.available.load(Ordering::SeqCst) && !self.bypass.active() {
                self.set_permission_mode(BYPASS).await?;
            }
        } else if self.bypass.active() || self.bypass.available.load(Ordering::SeqCst) {
            // Whenever the CLI could be bypassing, not only when CADRE believes it is: a
            // redundant `default` costs a round trip, a missing one leaves nobody asked.
            self.set_permission_mode("default").await?;
        }
        Ok(())
    }

    /// The SDK's session-scoped flag layer (`applyFlagSettings`), which is what `/effort` sets: it
    /// holds for every later request and is never written to a settings file.
    async fn set_effort(&self, effort: &str) -> Result<(), AdapterError> {
        self.control(
            "setEffort",
            json!({ "control": "setEffort", "value": effort }),
            "change reasoning effort",
        )
        .await?;
        Ok(())
    }

    /// Only once `system/init` advertised [`STEER_CAPABILITY`]; see [`Steers`].
    fn can_steer(&self) -> bool {
        self.steers.capable.load(Ordering::SeqCst)
    }

    /// Push `text` into the CLI's input under a fresh uuid while a turn runs.
    ///
    /// Measured on claude 2.1.280: the CLI reads it at the running turn's next tool-call gap and
    /// folds it into that turn — whose one `result` then lists both uuids, so [`Turns`] settles it
    /// once. Recorded in [`Steers`] **before** the request, because the replay echo can beat the
    /// host's reply. No turn running means nothing to steer: the CLI would take it as a new prompt.
    async fn steer(&self, steer_id: &str, text: &str) -> Result<SteerOutcome, AdapterError> {
        let _gate = self.steers.gate.lock().await;
        let joins = self.turns.running();
        if !self.can_steer() || joins.is_empty() {
            return Ok(SteerOutcome::NoTurn);
        }
        let uuid = uuid::Uuid::new_v4().to_string();
        self.steers.pending().insert(
            uuid.clone(),
            PendingSteer {
                steer_id: steer_id.to_string(),
                joins,
            },
        );
        let refused = match self
            .client
            .request(INPUT, json!({ "text": text, "uuid": uuid }))
            .await
        {
            Err(err) => err,
            Ok(reply) if reply.get("accepted").and_then(Value::as_bool) == Some(false) => reply
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("the Claude host did not accept the message")
                .to_string(),
            Ok(_) => return Ok(SteerOutcome::Pending),
        };
        self.steers.pending().remove(&uuid);
        Err(AdapterError::Other(refused))
    }

    /// `cancel_async_message` for a steer the CLI has not read: `true` before its replay echo and
    /// it never reaches the model, `false` after (both measured on claude 2.1.280).
    async fn unsteer(&self, steer_id: &str) -> Result<bool, AdapterError> {
        let _gate = self.steers.gate.lock().await;
        let uuid = self
            .steers
            .pending()
            .iter()
            .find(|(_, pending)| pending.steer_id == steer_id)
            .map(|(uuid, _)| uuid.clone());
        let Some(uuid) = uuid else {
            return Ok(false);
        };
        let outcome = self
            .control(
                "cancelAsyncMessage",
                json!({ "control": "cancelAsyncMessage", "value": uuid }),
                "withdraw a message sent into the running turn",
            )
            .await?;
        let cancelled = outcome.get("cancelled").and_then(Value::as_bool) == Some(true);
        if cancelled {
            self.steers.pending().remove(&uuid);
        }
        Ok(cancelled)
    }

    async fn interrupt(&self) -> Result<cadre_protocol::lifecycle::InterruptOutcome, AdapterError> {
        // No steer may be submitted while the turn is being stopped; see [`Steers::gate`].
        let _gate = self.steers.gate.lock().await;
        // Before the request, because the interrupted turn's `result` can beat the acknowledgement.
        // A refused interrupt needs no undoing: the daemon confirmed nothing, so it lets the marked
        // `result` settle the turn. See [`Turns`].
        self.turns.interrupting();
        self.control("interrupt", json!({ "control": "interrupt" }), "interrupt")
            .await?;
        /*
          `Confirmed`, and the distinction is the SDK's rather than ours: `query.interrupt()`
          resolves once the CLI has acknowledged, and the deleted `cadre-claude-sdk` reported
          `AlreadyIdle` only when its own `interrupt_receipt_v1` said nothing was running.

          **The receipt does exist on this side** — `interrupt()` in the pinned SDK resolves to
          `SDKControlInterruptResponse`, whose `still_queued` lists the commands that survived — and
          the host discards it (`packages/claude-host/src/session.mjs`'s `control`). So
          `AlreadyIdle` is unavailable because CADRE drops the receipt, not because the vendor withholds
          it. Whether `still_queued: []` would *establish* idleness is a separate question this driver
          has not answered: the plugin's own doc says the list covers only uuid-stamped main-thread
          messages, so an empty list does not mean nothing will run. Confirming that is what a future
          feature would have to do before claiming `AlreadyIdle` — and a caller acts on the outcome
          today (it decides whether to wait for a turn to settle), so guessing would be worse than
          the honest `Confirmed`.
        */
        Ok(cadre_protocol::lifecycle::InterruptOutcome::Confirmed)
    }

    async fn wait_for_exit(&self) -> Result<(), AdapterError> {
        let mut receipt = self.vendor_exit.clone();
        loop {
            if *receipt.borrow_and_update() {
                return Ok(());
            }
            if receipt.changed().await.is_err() {
                return Err(AdapterError::Other(
                    "Claude host disconnected without an observed managed writer exit; custody retained".into(),
                ));
            }
        }
    }

    async fn stop(&self) -> Result<(), AdapterError> {
        /*
          **The courtesy `close` is bounded, and the kill does not depend on it.** It was awaited
          unbounded, so a host whose `Session.close()` stalled — waiting on the SDK iterator's
          `return()`, which waits on `claude` — would hang shutdown before the transport was ever
          closed. The child is killed either way, so the only question is whether a caller waits for
          a politeness that may never come. (Raised by an independent review.)
        */
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            self.client.request(CLOSE, Value::Null),
        )
        .await;
        self.client.close();
        Ok(())
    }
}

#[cfg(test)]
mod auto_report_tests {
    use super::*;

    #[test]
    fn auto_is_reported_unless_cadre_asked_for_it() {
        let init = json!({ "type": "system", "subtype": "init", "permissionMode": "auto" });
        assert!(
            gate_disabled_report(&init, false, false).is_some(),
            "an auto CADRE did not ask for"
        );
        assert!(
            gate_disabled_report(&init, false, true).is_none(),
            "Approve for me"
        );
        let bypass = json!({ "type": "system", "subtype": "init", "permissionMode": BYPASS });
        assert!(
            gate_disabled_report(&bypass, false, true).is_some(),
            "asking for auto excuses only auto"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init(mode: &str) -> Value {
        json!({ "type": "system", "subtype": "init", "permissionMode": mode })
    }

    /// **The security report the deleted driver emitted and this one did not.**
    ///
    /// A gate that never fires is indistinguishable from a session where no tool needed one, so a
    /// `bypassPermissions` session that said nothing was a session a reader could not tell from an
    /// ordinary one. This is the regression #1177 introduced and this restores.
    #[test]
    fn a_self_answering_mode_is_reported() {
        for mode in ["bypassPermissions", "acceptEdits", "auto"] {
            let report = gate_disabled_report(&init(mode), false, false)
                .unwrap_or_else(|| panic!("{mode} must be reported"));
            assert_eq!(report.kind, EventKind::Error, "{mode}");
            let message = report.data["message"].as_str().unwrap_or_default();
            // The mode is named, and so is the consequence: a reader has to be able to tell what
            // happened without knowing the vendor's vocabulary.
            assert!(message.contains(mode), "{message}");
            assert!(
                message.contains(ungated_consequence(mode)),
                "the report must say what this mode actually costs: {message}"
            );
        }
    }

    /// **`acceptEdits` does not mean the gate is gone**, and saying so was an overstatement the
    /// deleted crate made too. It auto-approves file edits while other tools still reach CADRE's
    /// gate — so a reader told the gate is gone would mis-read what they were looking at, and a
    /// security message that overstates is one readers learn to discount.
    #[test]
    fn accept_edits_reports_a_partial_bypass() {
        let message = gate_disabled_report(&init("acceptEdits"), false, false).expect("reported");
        let text = message.data["message"].as_str().unwrap_or_default();
        assert!(
            text.contains("file edits"),
            "it must name what is auto-approved: {text}"
        );
        assert!(
            text.contains("still reach"),
            "and say the gate is not entirely gone: {text}"
        );
    }

    /// The other direction, and it is what keeps the report worth reading: every mode under which
    /// the CLI *does* ask stays quiet, so the error means something when it appears.
    ///
    /// `dontAsk` is in this list and is the one worth naming: it turns a prompt into a **denial**
    /// rather than an approval, so it is not a missing approval — which is what this report is
    /// about. An earlier cut called it an "asking" mode and drew the same conclusion from the wrong
    /// reason; see the constant.
    #[test]
    fn a_mode_that_asks_cadre_is_not_reported() {
        for mode in ["default", "plan", "dontAsk", "manual"] {
            assert!(
                gate_disabled_report(&init(mode), false, false).is_none(),
                "{mode} does not approve on the CLI's own behalf, so nothing should be reported"
            );
        }
    }

    /// **An unknown mode is not reported**, and this is the direction that is easy to get backwards.
    /// A denylist would warn here; a warning that fires on an ordinary session is one readers learn
    /// to skip, and `UNGATED_PERMISSION_MODES` is closed for exactly this reason.
    #[test]
    fn a_mode_this_build_does_not_know_is_not_reported() {
        assert!(gate_disabled_report(&init("someModeFromAFutureBuild"), false, false).is_none());
    }

    /// The discriminator, not just the field. This runs on every relayed message, so a frame that
    /// merely *carries* a `permissionMode` must not raise a security warning.
    #[test]
    fn only_an_init_frame_can_report() {
        let assistant = json!({
            "type": "assistant",
            "permissionMode": "bypassPermissions",
            "message": { "content": [] },
        });
        assert!(gate_disabled_report(&assistant, false, false).is_none());

        let other_system = json!({ "type": "system", "subtype": "task_started", "permissionMode": "bypassPermissions" });
        assert!(gate_disabled_report(&other_system, false, false).is_none());
    }

    /// A session over a host that reads every frame and answers none.
    fn wedged_session() -> (
        ClaudeHostSession,
        Arc<cadre_adapter::jsonrpc::ScriptedTransport>,
    ) {
        let transport = cadre_adapter::jsonrpc::ScriptedTransport::new(None);
        let client = JsonRpcClient::new(
            Arc::clone(&transport) as Arc<dyn cadre_adapter::jsonrpc::Transport>
        );
        let (sink, _events) = cadre_adapter::queue::channel();
        let (session, handlers) =
            ClaudeHostSession::new(Arc::clone(&client), sink, "claude".into(), Arc::default());
        client.start(handlers);
        (session, transport)
    }

    /// **A wedged host cannot hold `set_model` for ever.** The deleted driver bounded its control
    /// round trips; the port did not, so a host that stopped answering hung the caller — and the
    /// daemon task behind it — indefinitely. Paused clock: the 120 s pass in no real time.
    #[tokio::test(start_paused = true)]
    async fn set_model_is_bounded_and_names_the_control() {
        let (session, transport) = wedged_session();
        let started = tokio::time::Instant::now();
        /*
          The outer timeout is what makes an *unbounded* control fail here rather than hang: on a
          paused clock a runtime with no pending timer parks for ever, so without it the very defect
          this test exists for would stall the suite instead of turning it red.
        */
        let err = tokio::time::timeout(CONTROL_TIMEOUT * 2, session.set_model("opus"))
            .await
            .expect("set_model must give up on its own, not wait for ever")
            .expect_err("a host that never answers must not hang the caller");
        assert!(started.elapsed() >= CONTROL_TIMEOUT, "it gave up early");
        assert!(err.to_string().contains("setModel"), "{err}");
        // The request was written: the bound is on the reply, not on reaching the host.
        assert_eq!(transport.sent()[0]["params"]["control"], "setModel");
    }

    #[tokio::test(start_paused = true)]
    async fn interrupt_is_bounded_and_names_the_control() {
        let (session, _transport) = wedged_session();
        let err = session
            .interrupt()
            .await
            .expect_err("a host that never answers must not hang the caller");
        assert!(err.to_string().contains("interrupt"), "{err}");
    }

    #[tokio::test(start_paused = true)]
    async fn set_permission_mode_is_bounded_and_names_the_control() {
        let (session, _transport) = wedged_session();
        let err = session
            .set_permission_mode("plan")
            .await
            .expect_err("a host that never answers must not hang the caller");
        assert!(err.to_string().contains("setPermissionMode"), "{err}");
    }

    /// **Every control, not just `set_model`, refuses a host-side "unsupported".**
    ///
    /// The host reports a control this build does not know as `{ok: false, unsupported: true}`
    /// rather than as a JSON-RPC error. Only `set_model` used to look, so a refused permission-mode
    /// change — or a refused interrupt — was taken for a success and the daemon's binding moved
    /// anyway. An independent review found it.
    ///
    /// The four controls CADRE has are named here individually, deliberately. A fifth added
    /// later is **not** covered by this case — the array and the dispatch are both hand-written, so
    /// there is nothing to enumerate (an earlier version of this comment claimed otherwise, which
    /// an independent review corrected). What it does guarantee is that the four that exist are
    /// right, and that a regression in the shared `control` is caught.
    #[tokio::test]
    async fn a_host_refusal_is_an_error_for_every_control() {
        for (name, control) in [
            ("setModel", 0),
            ("setPermissionMode", 1),
            ("interrupt", 2),
            ("setEffort", 3),
        ] {
            let (session, transport) = wedged_session();
            // Answer the request the client is about to make, in the refusal shape the host sends.
            let answering = tokio::spawn({
                let transport = Arc::clone(&transport);
                async move {
                    for _ in 0..1_000 {
                        // The request the session just wrote: take its id and reply on it.
                        if let Some(id) = transport
                            .sent()
                            .last()
                            .and_then(|frame| frame.get("id"))
                            .cloned()
                        {
                            transport.feed(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "ok": false,
                                    "unsupported": true,
                                    "reason": "the build said no",
                                },
                            }));
                            return;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                }
            });
            let outcome = match control {
                0 => session.set_model("opus").await.map(|()| String::new()),
                1 => session
                    .set_permission_mode("plan")
                    .await
                    .map(|()| String::new()),
                2 => session.interrupt().await.map(|o| format!("{o:?}")),
                _ => session.set_effort("high").await.map(|()| String::new()),
            };
            answering.abort();
            if control == 3 {
                // The frame names the host's own control and carries the level untouched.
                let sent = transport.sent();
                let request = sent.last().expect("the control was sent");
                assert_eq!(request["params"]["control"], "setEffort");
                assert_eq!(request["params"]["value"], "high");
            }
            let err = outcome
                .err()
                .unwrap_or_else(|| panic!("{name} took a refusal for a success"));
            assert!(
                err.to_string().contains("the build said no"),
                "{name}: the refusal's own reason must reach the caller: {err}"
            );
        }
    }

    /// The other direction: a host that answers inside the bound is answered, so the bound is not
    /// simply refusing every control.
    #[tokio::test(start_paused = true)]
    async fn an_answered_control_still_succeeds() {
        let (session, transport) = wedged_session();
        let feeder = Arc::clone(&transport);
        let answer = tokio::spawn(async move {
            assert!(feeder.wrote(1).await, "the control was never written");
            let id = feeder.sent()[0]["id"].clone();
            feeder.feed(json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } }));
        });
        session
            .set_model("opus")
            .await
            .expect("an answered control");
        answer.await.expect("the feeder task");
    }

    /// A session whose host relays what it is fed, with the session's own MCP names.
    fn relaying_session(
        ours: &[&str],
    ) -> (
        ClaudeHostSession,
        Arc<cadre_adapter::jsonrpc::ScriptedTransport>,
        cadre_adapter::queue::Events,
    ) {
        let transport = cadre_adapter::jsonrpc::ScriptedTransport::new(None);
        let client = JsonRpcClient::new(
            Arc::clone(&transport) as Arc<dyn cadre_adapter::jsonrpc::Transport>
        );
        let (sink, events) = cadre_adapter::queue::channel();
        let names = ours.iter().map(|name| (*name).to_string()).collect();
        let (session, handlers) =
            ClaudeHostSession::new(Arc::clone(&client), sink, "claude".into(), Arc::new(names));
        client.start(handlers);
        (session, transport, events)
    }

    /// Feed one `event` notification and collect what the session made of it.
    ///
    /// Through the client's handlers rather than by calling the helpers, because every defect these
    /// cases guard was a helper that existed and was correct while the handler never called it.
    async fn relayed(
        transport: &cadre_adapter::jsonrpc::ScriptedTransport,
        events: &mut cadre_adapter::queue::Events,
        message: Value,
    ) -> Vec<NormalizedEvent> {
        transport
            .feed(json!({ "jsonrpc": "2.0", "method": EVENT, "params": { "message": message } }));
        let mut out = Vec::new();
        while let Ok(Some(event)) =
            tokio::time::timeout(std::time::Duration::from_millis(300), events.recv()).await
        {
            out.push(event);
        }
        out
    }

    /// **#1476: the session knows which transcript is its own.** Before, this driver answered
    /// `None` for ever, so the daemon could never link a chat to its `<id>.jsonl`.
    #[tokio::test]
    async fn the_session_id_is_the_named_one_until_the_cli_says_otherwise() {
        let (session, transport, mut events) = relaying_session(&[]);
        assert_eq!(session.vendor_session_id(), None);
        session.expect_native_id(Some("s-1".into()));
        assert_eq!(session.vendor_session_id().as_deref(), Some("s-1"));

        // Another frame naming an id says nothing about the transcript.
        relayed(
            &transport,
            &mut events,
            json!({ "type": "result", "subtype": "success", "session_id": "other" }),
        )
        .await;
        assert_eq!(session.vendor_session_id().as_deref(), Some("s-1"));

        // The CLI's own `init` is the authority: a CLI that ignored the name is followed.
        relayed(
            &transport,
            &mut events,
            json!({ "type": "system", "subtype": "init", "session_id": "8d2344a8-cli-minted" }),
        )
        .await;
        assert_eq!(
            session.vendor_session_id().as_deref(),
            Some("8d2344a8-cli-minted")
        );
        // A later expectation cannot overrule what the CLI said.
        session.expect_native_id(Some("s-2".into()));
        assert_eq!(
            session.vendor_session_id().as_deref(),
            Some("8d2344a8-cli-minted")
        );
    }

    /// The frame the CLI writes for an aborted turn (spike run 5).
    fn aborted_result() -> Value {
        json!({
            "type": "result", "subtype": "error_during_execution", "is_error": true,
            "terminal_reason": "aborted_streaming",
        })
    }

    /// Answer the next request the session writes with `reply`, optionally feeding `before` first —
    /// a notification the host emits while the request is still pending.
    fn answer_next(
        transport: &Arc<cadre_adapter::jsonrpc::ScriptedTransport>,
        reply: Value,
        before: Option<Value>,
    ) -> tokio::task::JoinHandle<()> {
        let feeder = Arc::clone(transport);
        let written = transport.sent().len();
        tokio::spawn(async move {
            assert!(
                feeder.wrote(written + 1).await,
                "the request was never written"
            );
            if let Some(before) = before {
                feeder.feed(
                    json!({ "jsonrpc": "2.0", "method": EVENT, "params": { "message": before } }),
                );
            }
            let id = feeder.sent()[written]["id"].clone();
            feeder.feed(json!({ "jsonrpc": "2.0", "id": id, "result": reply }));
        })
    }

    /// Interrupt, with the host acknowledging.
    async fn acknowledged_interrupt(
        session: &ClaudeHostSession,
        transport: &Arc<cadre_adapter::jsonrpc::ScriptedTransport>,
    ) {
        let answer = answer_next(transport, json!({ "ok": true }), None);
        session
            .interrupt()
            .await
            .expect("an acknowledged interrupt");
        answer.await.expect("the feeder task");
    }

    /// Send a message, with the host accepting it.
    async fn accepted_send(
        session: &ClaudeHostSession,
        transport: &Arc<cadre_adapter::jsonrpc::ScriptedTransport>,
    ) {
        let answer = answer_next(transport, json!({ "accepted": true }), None);
        session.send("next").await.expect("an accepted send");
        answer.await.expect("the feeder task");
    }

    #[tokio::test]
    async fn vision_input_is_inline_exact_bounded_and_refusals_are_reported() {
        use base64::Engine as _;
        let (session, transport, _events) = relaying_session(&[]);
        let png = base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aL1kAAAAASUVORK5CYII=").unwrap();
        let answer = answer_next(&transport, json!({"accepted":true}), None);
        session.send_pngs("Compare", &[&png, &png]).await.unwrap();
        answer.await.unwrap();
        let input = transport
            .sent()
            .into_iter()
            .find(|frame| frame["method"] == INPUT)
            .unwrap();
        assert_eq!(input["params"]["text"], "Compare");
        assert_eq!(input["params"]["images"].as_array().unwrap().len(), 2);
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(input["params"]["images"][0].as_str().unwrap())
                .unwrap(),
            png
        );
        assert!(!input["params"]["uuid"].as_str().unwrap().is_empty());
        let before = transport.sent().len();
        assert!(session.send_pngs("Compare", &[]).await.is_err());
        assert!(session
            .send_pngs("Compare", &[b"/tmp/image.png"])
            .await
            .is_err());
        assert!(session
            .send_pngs("Compare", &[&png, &png, &png, &png, &png])
            .await
            .is_err());
        assert_eq!(transport.sent().len(), before);
        let answer = answer_next(
            &transport,
            json!({"accepted":false,"reason":"images refused"}),
            None,
        );
        assert!(session
            .send_pngs("Compare", &[&png])
            .await
            .unwrap_err()
            .to_string()
            .contains("images refused"));
        answer.await.unwrap();
    }

    /// **#1372.** "Send now" interrupts and then sends; the CLI's `result` for the aborted turn
    /// arrives after that. Unmarked, it settled the new round — which then read idle and, before the
    /// normalizer fix, "failed / error_during_execution" while it was running. Marked, the daemon
    /// drops it. This is the fallback for a `result` with no uuid to correlate on.
    #[tokio::test]
    async fn an_aborted_result_after_send_now_is_marked_as_the_interrupted_turns() {
        let (session, transport, mut events) = relaying_session(&[]);
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        let out = relayed(&transport, &mut events, aborted_result()).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(unmarked_settles(&out).is_empty(), "{out:?}");

        // Only that one: the new turn's own end is relayed as usual.
        let out = relayed(
            &transport,
            &mut events,
            json!({ "type": "result", "subtype": "success", "result": "done" }),
        )
        .await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].data["phase"], "result");
    }

    /// The same, when the aborted `result` beats the host's reply to the send. The daemon has
    /// already opened the new round, so this is the new turn's `result` no more than the other one.
    #[tokio::test]
    async fn an_aborted_result_racing_the_send_reply_is_still_marked() {
        let (session, transport, mut events) = relaying_session(&[]);
        acknowledged_interrupt(&session, &transport).await;
        let answer = answer_next(
            &transport,
            json!({ "accepted": true }),
            Some(aborted_result()),
        );
        session.send("next").await.expect("an accepted send");
        answer.await.expect("the feeder task");
        let out = drained(&mut events).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(unmarked_settles(&out).is_empty(), "{out:?}");
    }

    /// **A plain Stop relays it** (the independent review's finding). The CLI kills the running tool
    /// and its late `tool_result` puts the session back to `running`, so the aborted `result` is the
    /// one thing left to settle it — as `cancelled`, agreeing with the daemon's own settle. Marked,
    /// and the daemon keeps it, because it has opened no round since.
    #[tokio::test]
    async fn an_aborted_result_after_a_plain_stop_is_relayed_as_interrupted() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        let out = relayed(&transport, &mut events, result_of(&transport, 0, true)).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].kind, EventKind::Status);
        assert_eq!(out[0].data["interrupted"], json!(true));
        assert_eq!(out[0].data[INTERRUPTED_TURN_KEY], INTERRUPTED_TURN_STOPPED);
    }

    /// The other direction: an aborted turn this session did not ask to stop still ends the turn,
    /// as `cancelled` — never as an error, and never silently.
    #[tokio::test]
    async fn an_unrequested_aborted_result_still_settles_as_interrupted() {
        let (_session, transport, mut events) = relaying_session(&[]);
        let out = relayed(&transport, &mut events, aborted_result()).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].kind, EventKind::Status);
        assert_eq!(
            out[0].data,
            json!({ "phase": "result", "interrupted": true })
        );
    }

    /// An interrupt that raced a turn finishing on its own (or found nothing running) has no aborted
    /// `result` left to come, so it must not mark the abort of a *later* turn.
    #[tokio::test]
    async fn a_turn_that_ended_on_its_own_spends_the_pending_interrupt() {
        let (session, transport, mut events) = relaying_session(&[]);
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        relayed(
            &transport,
            &mut events,
            json!({ "type": "result", "subtype": "success" }),
        )
        .await;
        let out = relayed(&transport, &mut events, aborted_result()).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].data["interrupted"], json!(true));
        assert_eq!(unmarked_settles(&out).len(), 1, "{out:?}");
    }

    /// What an earlier interrupt left behind cannot swallow the `result` of a later one that is still
    /// in flight: if that one then fails, its `result` is the only thing that settles the turn
    /// (the second independent review's case).
    #[tokio::test]
    async fn a_stale_interrupt_cannot_swallow_a_result_during_a_later_one() {
        let (session, transport, mut events) = relaying_session(&[]);
        // An interrupt that found nothing running, then a send: the state says "superseded".
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        // Interrupting that turn: its aborted result beats a reply that refuses.
        let answer = answer_next(
            &transport,
            json!({ "ok": false, "unsupported": true, "reason": "no" }),
            Some(aborted_result()),
        );
        session
            .interrupt()
            .await
            .expect_err("a refused interrupt is an error");
        answer.await.expect("the feeder task");
        // Marked, since an interrupt was asked for; relayed, so the daemon — which confirmed
        // nothing — settles the turn with it.
        let out = drained(&mut events).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].data["interrupted"], json!(true));
    }

    /// A refused interrupt settled nothing in the daemon, so the turn's own abort must settle it —
    /// even when a send follows.
    #[tokio::test]
    async fn a_failed_interrupt_does_not_swallow_the_result() {
        let (session, transport, mut events) = relaying_session(&[]);
        let answer = answer_next(
            &transport,
            json!({ "ok": false, "unsupported": true, "reason": "no" }),
            None,
        );
        session
            .interrupt()
            .await
            .expect_err("a refused interrupt is an error");
        answer.await.expect("the feeder task");
        accepted_send(&session, &transport).await;
        let out = relayed(&transport, &mut events, aborted_result()).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].data["interrupted"], json!(true));
    }

    /// Everything relayed until the stream goes quiet.
    async fn drained(events: &mut cadre_adapter::queue::Events) -> Vec<NormalizedEvent> {
        let mut out = Vec::new();
        while let Ok(Some(event)) =
            tokio::time::timeout(std::time::Duration::from_millis(300), events.recv()).await
        {
            out.push(event);
        }
        out
    }

    /// The uuid the session sent its `nth` message with, as the CLI echoes it on that turn's
    /// `result` (`user_message_uuid`, measured on `claude 2.1.280`). `null` from a session that
    /// sends none.
    fn sent_uuid(transport: &cadre_adapter::jsonrpc::ScriptedTransport, nth: usize) -> Value {
        transport
            .sent()
            .iter()
            .filter(|frame| frame["method"] == INPUT)
            .nth(nth)
            .map(|frame| frame["params"]["uuid"].clone())
            .expect("that message was sent")
    }

    /// The `result` the CLI writes for the turn the `nth` message started.
    fn result_of(
        transport: &cadre_adapter::jsonrpc::ScriptedTransport,
        nth: usize,
        aborted: bool,
    ) -> Value {
        let uuid = sent_uuid(transport, nth);
        let mut frame = if aborted {
            aborted_result()
        } else {
            json!({ "type": "result", "subtype": "success", "is_error": false,
                    "terminal_reason": "completed", "result": "done" })
        };
        if !uuid.is_null() {
            frame["user_message_uuid"] = uuid.clone();
            frame["user_message_uuids"] = json!([uuid]);
        }
        frame
    }

    /// The relayed events that would end whatever round the daemon has open: a settling `result`
    /// that does not say it belongs to an interrupted turn. (The daemon drops a marked one once it
    /// has opened a newer round, and only the daemon knows when that was.)
    fn unmarked_settles(out: &[NormalizedEvent]) -> Vec<&NormalizedEvent> {
        out.iter()
            .filter(|e| e.kind == EventKind::Status && e.data["phase"] == "result")
            .filter(|e| e.data.get(INTERRUPTED_TURN_KEY).is_none())
            .collect()
    }

    /// **Race A** (left open by #1397). The daemon's delivery logs the new `user_message` — opening
    /// the new round — and then changes the reasoning effort before it calls `send`. The aborted
    /// `result` of the interrupted turn lands inside that control round trip. It was relayed as an
    /// ordinary settle, and the daemon ended the new round with it as `cancelled`.
    #[tokio::test]
    async fn race_a_an_aborted_result_during_the_effort_change_is_not_an_ordinary_settle() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        let answer = answer_next(
            &transport,
            json!({ "ok": true }),
            Some(result_of(&transport, 0, true)),
        );
        session.set_effort("high").await.expect("effort changed");
        answer.await.expect("the feeder task");
        accepted_send(&session, &transport).await;
        let out = drained(&mut events).await;
        assert!(
            unmarked_settles(&out).is_empty(),
            "the interrupted turn's result can settle the new round: {out:?}"
        );
    }

    /// **Race B** (left open by #1397). The turn finished on its own just as it was interrupted, so
    /// its `result` is a success, and it arrives after the next send. It belongs to the old turn and
    /// must not settle the new one; the new turn's own `result` still does.
    #[tokio::test]
    async fn race_b_the_old_turns_natural_result_after_send_now_is_not_an_ordinary_settle() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        let out = relayed(&transport, &mut events, result_of(&transport, 0, false)).await;
        assert!(
            unmarked_settles(&out).is_empty(),
            "the old turn's natural result can settle the new round: {out:?}"
        );

        let out = relayed(&transport, &mut events, result_of(&transport, 1, false)).await;
        assert_eq!(
            unmarked_settles(&out).len(),
            1,
            "the new turn's own result must settle it: {out:?}"
        );
    }

    /// The `system/init` a CLI that can steer sends (claude 2.1.280's capability list, in part).
    fn init_with(capabilities: &[&str]) -> Value {
        json!({ "type": "system", "subtype": "init", "capabilities": capabilities })
    }

    /// The echo `--replay-user-messages` writes when the CLI reads the message sent as `uuid`.
    fn replay_of(uuid: &Value, text: &str) -> Value {
        json!({ "type": "user", "isReplay": true, "uuid": uuid,
                "message": { "role": "user", "content": text }, "parent_tool_use_id": null })
    }

    /// The uuid the `nth` input frame went out under, steers included.
    fn input_uuid(transport: &cadre_adapter::jsonrpc::ScriptedTransport, nth: usize) -> Value {
        sent_uuid(transport, nth)
    }

    /// **No steer without the capability** (#1443): a CLI that never advertised
    /// `interrupt_receipt_v1` keeps the queue, and nothing is written to it.
    #[tokio::test]
    async fn a_cli_without_the_capability_cannot_steer() {
        let (session, transport, mut events) = relaying_session(&[]);
        relayed(
            &transport,
            &mut events,
            init_with(&["mcp_read_resource_v1"]),
        )
        .await;
        accepted_send(&session, &transport).await;
        assert!(!session.can_steer());
        assert_eq!(
            session.steer("q1", "only Source").await.unwrap(),
            SteerOutcome::NoTurn
        );
        assert_eq!(
            transport
                .sent()
                .iter()
                .filter(|f| f["method"] == INPUT)
                .count(),
            1
        );
    }

    /// With the capability but no turn running, a steer would start a new turn: refused as `NoTurn`.
    #[tokio::test]
    async fn a_steer_with_no_running_turn_is_not_sent() {
        let (session, transport, mut events) = relaying_session(&[]);
        relayed(&transport, &mut events, init_with(&[STEER_CAPABILITY])).await;
        assert!(session.can_steer());
        assert_eq!(
            session.steer("q1", "only Source").await.unwrap(),
            SteerOutcome::NoTurn
        );
        assert!(!transport.sent().iter().any(|f| f["method"] == INPUT));
    }

    /// **The whole Claude path** (measured on claude 2.1.280): pushed mid-turn and `Pending`; the
    /// prompt's own replay is dropped; the steer's replay becomes the delivery naming the daemon's
    /// id; and the turn's one `result`, listing both uuids, settles it once and unmarked.
    #[tokio::test]
    async fn a_steer_is_delivered_where_the_cli_reads_it_and_the_turn_settles_once() {
        let (session, transport, mut events) = relaying_session(&[]);
        relayed(&transport, &mut events, init_with(&[STEER_CAPABILITY])).await;
        accepted_send(&session, &transport).await;
        let prompt = input_uuid(&transport, 0);
        let out = relayed(&transport, &mut events, replay_of(&prompt, "next")).await;
        assert!(
            out.is_empty(),
            "an ordinary replay is not conversation: {out:?}"
        );

        let answer = answer_next(&transport, json!({ "accepted": true }), None);
        assert_eq!(
            session.steer("q1", "only Source").await.unwrap(),
            SteerOutcome::Pending
        );
        answer.await.unwrap();
        let steer = input_uuid(&transport, 1);
        assert_ne!(steer, prompt);

        let out = relayed(&transport, &mut events, replay_of(&steer, "only Source")).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].data["phase"], STEER_DELIVERED_PHASE);
        assert_eq!(out[0].data[STEER_ID_KEY], "q1");
        assert_eq!(out[0].data[STEER_STARTED_TURN_KEY], false);
        // Read once: a second echo of the same uuid is not a second delivery.
        assert!(
            relayed(&transport, &mut events, replay_of(&steer, "only Source"))
                .await
                .is_empty()
        );

        let mut result = result_of(&transport, 0, false);
        result["user_message_uuids"] = json!([prompt, steer]);
        let out = relayed(&transport, &mut events, result).await;
        assert_eq!(unmarked_settles(&out).len(), 1, "{out:?}");
        assert!(
            session.turns.running().is_empty(),
            "the folded result retires both"
        );
    }

    /// Withdrawn before it was read: the cancel reaches the CLI by uuid, and a later echo (which the
    /// CLI would not write) delivers nothing. After it is read, `unsteer` is `false` without asking.
    #[tokio::test]
    async fn an_unread_steer_can_be_withdrawn_and_a_read_one_cannot() {
        let (session, transport, mut events) = relaying_session(&[]);
        relayed(&transport, &mut events, init_with(&[STEER_CAPABILITY])).await;
        accepted_send(&session, &transport).await;
        let answer = answer_next(&transport, json!({ "accepted": true }), None);
        session.steer("q1", "only Source").await.unwrap();
        answer.await.unwrap();
        let steer = input_uuid(&transport, 1);

        let answer = answer_next(&transport, json!({ "ok": true, "cancelled": true }), None);
        assert!(session.unsteer("q1").await.unwrap());
        answer.await.unwrap();
        let cancel = transport.sent().last().cloned().unwrap();
        assert_eq!(cancel["params"]["control"], "cancelAsyncMessage");
        assert_eq!(cancel["params"]["value"], steer);
        assert!(relayed(&transport, &mut events, replay_of(&steer, "x"))
            .await
            .is_empty());

        let answer = answer_next(&transport, json!({ "accepted": true }), None);
        session.steer("q2", "only Docs").await.unwrap();
        answer.await.unwrap();
        let second = input_uuid(&transport, 2);
        relayed(&transport, &mut events, replay_of(&second, "only Docs")).await;
        let before = transport.sent().len();
        assert!(!session.unsteer("q2").await.unwrap());
        assert_eq!(
            transport.sent().len(),
            before,
            "nothing to cancel once read"
        );
    }

    /// A steer the turn outran: read after the turn's `result`, as the next turn's prompt. The
    /// delivery says so, and that turn's own `result` is not mistaken for an interrupted one.
    #[tokio::test]
    async fn a_steer_read_after_its_turn_ended_says_it_started_one() {
        let (session, transport, mut events) = relaying_session(&[]);
        relayed(&transport, &mut events, init_with(&[STEER_CAPABILITY])).await;
        accepted_send(&session, &transport).await;
        let answer = answer_next(&transport, json!({ "accepted": true }), None);
        session.steer("q1", "only Source").await.unwrap();
        answer.await.unwrap();
        let steer = input_uuid(&transport, 1);
        relayed(&transport, &mut events, result_of(&transport, 0, false)).await;
        let out = relayed(&transport, &mut events, replay_of(&steer, "only Source")).await;
        assert_eq!(out[0].data[STEER_STARTED_TURN_KEY], true, "{out:?}");
        assert!(!session.turns.running().is_empty());
    }

    /// **A late echo after the queue flushed is still a new turn** (independent review). The
    /// steered turn ends, the daemon flushes another message (its uuid is now open), and only then
    /// does the CLI read the steer — as the next prompt. It must say it started a turn, not join
    /// the flushed message's.
    #[tokio::test]
    async fn a_steer_read_after_a_flush_is_not_taken_for_a_join() {
        let (session, transport, mut events) = relaying_session(&[]);
        relayed(&transport, &mut events, init_with(&[STEER_CAPABILITY])).await;
        accepted_send(&session, &transport).await;
        let answer = answer_next(&transport, json!({ "accepted": true }), None);
        session.steer("q1", "only Source").await.unwrap();
        answer.await.unwrap();
        let steer = input_uuid(&transport, 1);
        relayed(&transport, &mut events, result_of(&transport, 0, false)).await;
        accepted_send(&session, &transport).await;
        let out = relayed(&transport, &mut events, replay_of(&steer, "only Source")).await;
        assert_eq!(out[0].data[STEER_STARTED_TURN_KEY], true, "{out:?}");
    }

    /// **Each message carries its own uuid**, which is what the CLI echoes on its turn's `result`.
    #[tokio::test]
    async fn every_message_is_sent_with_a_fresh_uuid() {
        let (session, transport, _events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        accepted_send(&session, &transport).await;
        let (first, second) = (sent_uuid(&transport, 0), sent_uuid(&transport, 1));
        assert!(first.as_str().is_some_and(|u| u.len() == 36), "{first}");
        assert_ne!(first, second);
    }

    /// **The uuid says whose `result` it is, not the subtype.** After a plain Stop, the next message's
    /// own `result` is not the interrupted turn's — even if it is an abort nobody asked for here.
    #[tokio::test]
    async fn the_next_turns_result_is_not_marked_by_an_earlier_interrupt() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        let out = relayed(&transport, &mut events, result_of(&transport, 1, true)).await;
        assert_eq!(unmarked_settles(&out).len(), 1, "{out:?}");
        // And the interrupted turn's own, arriving last, is still known for what it is.
        let out = relayed(&transport, &mut events, result_of(&transport, 0, true)).await;
        assert!(unmarked_settles(&out).is_empty(), "{out:?}");
    }

    /// **A `result` that consumed the newest message ends the live turn**, even when it also names an
    /// interrupted one (the CLI can fold a queued message into the turn it is running). Marking it
    /// would leave the live turn with no `result` to end it.
    #[tokio::test]
    async fn a_result_that_folded_in_the_live_message_is_not_marked() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        let mut folded = result_of(&transport, 1, false);
        folded["user_message_uuids"] = json!([sent_uuid(&transport, 0), sent_uuid(&transport, 1)]);
        let out = relayed(&transport, &mut events, folded).await;
        assert_eq!(unmarked_settles(&out).len(), 1, "{out:?}");
    }

    /// **A `result` with no uuid answers none of the recorded turns**, so it must not make the session
    /// forget one. A turn the CLI starts by itself (a stopped subagent wakes the parent) reports no
    /// uuid, and can end between an interrupted turn and that turn's own `result`.
    #[tokio::test]
    async fn a_result_with_no_uuid_does_not_forget_an_interrupted_turn() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        relayed(
            &transport,
            &mut events,
            json!({ "type": "result", "subtype": "success", "result": "woken" }),
        )
        .await;
        accepted_send(&session, &transport).await;
        let out = relayed(&transport, &mut events, result_of(&transport, 0, false)).await;
        assert!(unmarked_settles(&out).is_empty(), "{out:?}");
    }

    /// **A refused send opened no turn**, so it did not supersede the interrupted one. The host's
    /// refusal is a successful reply saying `accepted: false` (a session that has ended), and it is
    /// an error to the caller (the independent review's finding: it used to read as delivered).
    #[tokio::test]
    async fn a_refused_send_does_not_supersede_the_interrupted_turn() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        let answer = answer_next(
            &transport,
            json!({ "ok": true, "accepted": false, "reason": "the session has ended" }),
            None,
        );
        let err = session.send("refused").await.expect_err("a refused send");
        answer.await.expect("the feeder task");
        assert!(err.to_string().contains("the session has ended"), "{err}");
        let out = relayed(&transport, &mut events, result_of(&transport, 0, true)).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].data[INTERRUPTED_TURN_KEY], INTERRUPTED_TURN_STOPPED);
    }

    /// The same for a `result` with no uuid, which falls back to "a message was sent since".
    #[tokio::test]
    async fn a_refused_send_does_not_supersede_on_the_fallback_either() {
        let (session, transport, mut events) = relaying_session(&[]);
        acknowledged_interrupt(&session, &transport).await;
        let answer = answer_next(
            &transport,
            json!({ "ok": true, "accepted": false, "reason": "the session has ended" }),
            None,
        );
        session.send("refused").await.expect_err("a refused send");
        answer.await.expect("the feeder task");
        let out = relayed(&transport, &mut events, aborted_result()).await;
        assert_eq!(out[0].data[INTERRUPTED_TURN_KEY], INTERRUPTED_TURN_STOPPED);
    }

    /// **Which mark: has a later message been accepted?** Inside the daemon's delivery window (Race
    /// A) it has not, so the daemon decides; once it has (Race B), the `result` is superseded.
    #[tokio::test]
    async fn the_mark_says_whether_a_later_message_was_accepted() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        let out = relayed(&transport, &mut events, result_of(&transport, 0, true)).await;
        assert_eq!(out[0].data[INTERRUPTED_TURN_KEY], INTERRUPTED_TURN_STOPPED);

        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        let out = relayed(&transport, &mut events, result_of(&transport, 1, false)).await;
        assert_eq!(
            out[0].data[INTERRUPTED_TURN_KEY],
            INTERRUPTED_TURN_SUPERSEDED
        );
    }

    /// **Superseded stays superseded through the next interrupt** (the independent review's second
    /// pass). Send now replaces A with B; B is then stopped and the interrupt refused; A's late
    /// `result` must still say it was superseded, and B's own must not.
    #[tokio::test]
    async fn a_later_interrupt_does_not_unsupersede_an_earlier_turn() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        let answer = answer_next(
            &transport,
            json!({ "ok": false, "unsupported": true, "reason": "no" }),
            None,
        );
        session.interrupt().await.expect_err("a refused interrupt");
        answer.await.expect("the feeder task");
        let out = relayed(&transport, &mut events, result_of(&transport, 0, true)).await;
        assert_eq!(
            out[0].data[INTERRUPTED_TURN_KEY], INTERRUPTED_TURN_SUPERSEDED,
            "{out:?}"
        );
        let out = relayed(&transport, &mut events, result_of(&transport, 1, false)).await;
        assert_eq!(out[0].data[INTERRUPTED_TURN_KEY], INTERRUPTED_TURN_STOPPED);
    }

    /// **A folded `result` is superseded only if every turn it answers was.** As above, but the CLI
    /// reports A and B in one `result`: B was stopped by an interrupt that was refused, and nothing
    /// replaced it, so the daemon must still be able to settle B with it.
    #[tokio::test]
    async fn a_folded_result_is_superseded_only_if_every_turn_it_answers_was() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        let answer = answer_next(
            &transport,
            json!({ "ok": false, "unsupported": true, "reason": "no" }),
            None,
        );
        session.interrupt().await.expect_err("a refused interrupt");
        answer.await.expect("the feeder task");
        let mut folded = result_of(&transport, 1, false);
        folded["user_message_uuids"] = json!([sent_uuid(&transport, 0), sent_uuid(&transport, 1)]);
        let out = relayed(&transport, &mut events, folded).await;
        assert_eq!(
            out[0].data[INTERRUPTED_TURN_KEY], INTERRUPTED_TURN_STOPPED,
            "{out:?}"
        );
    }

    /// **Nothing is evicted once the CLI echoes uuids**, so a turn with many messages sent into it
    /// keeps its mark (the review's third pass).
    #[tokio::test]
    async fn a_running_turn_is_not_evicted_once_the_cli_echoes() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        relayed(&transport, &mut events, result_of(&transport, 0, false)).await;
        accepted_send(&session, &transport).await;
        for _ in 0..MAX_TRACKED_TURNS {
            accepted_send(&session, &transport).await;
        }
        acknowledged_interrupt(&session, &transport).await;
        let out = relayed(&transport, &mut events, result_of(&transport, 1, true)).await;
        assert_eq!(out[0].data[INTERRUPTED_TURN_KEY], INTERRUPTED_TURN_STOPPED);
    }

    /// **Every message still waiting on its `result` is interrupted, not only the newest** (the
    /// independent review's finding). A message sent without the queue flag reaches a CLI that is
    /// still running the turn before it; Stop interrupts that turn, whose `result` names only itself.
    #[tokio::test]
    async fn an_interrupt_covers_a_message_sent_into_a_running_turn() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        accepted_send(&session, &transport).await;
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        let out = relayed(&transport, &mut events, result_of(&transport, 0, true)).await;
        assert_eq!(
            out[0].data[INTERRUPTED_TURN_KEY], INTERRUPTED_TURN_SUPERSEDED,
            "{out:?}"
        );
        // And the message sent after the Stop still ends its own turn.
        let out = relayed(&transport, &mut events, result_of(&transport, 2, false)).await;
        assert_eq!(unmarked_settles(&out).len(), 1, "{out:?}");
    }

    /// **A turn that already reported its `result` is not interrupted by a later Stop**, so the next
    /// turn's `result` settles as usual.
    #[tokio::test]
    async fn an_interrupt_after_the_result_marks_nothing() {
        let (session, transport, mut events) = relaying_session(&[]);
        accepted_send(&session, &transport).await;
        relayed(&transport, &mut events, result_of(&transport, 0, false)).await;
        acknowledged_interrupt(&session, &transport).await;
        accepted_send(&session, &transport).await;
        let out = relayed(&transport, &mut events, result_of(&transport, 1, false)).await;
        assert_eq!(unmarked_settles(&out).len(), 1, "{out:?}");
    }

    /// **The report reaches the event stream**, not merely `gate_disabled_report`'s return value.
    /// The port lost it at the call site, which no test of the function alone can see.
    #[tokio::test]
    async fn a_bypassed_gate_is_reported_on_the_event_stream() {
        let (_session, transport, mut events) = relaying_session(&[]);
        let out = relayed(&transport, &mut events, init("bypassPermissions")).await;
        assert!(
            out.iter().any(|e| e.kind == EventKind::Error
                && e.data["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("bypassPermissions"))),
            "no gate report among {out:?}"
        );
    }

    /// **A bypass CADRE asked for is not a security error (#1417).** No-approval mode launches the
    /// CLI in `bypassPermissions`, and it says so on every turn's `system/init`; a red row per turn
    /// would replace the noise #1417 removed. A bypass CADRE did *not* ask for is still reported.
    #[tokio::test]
    async fn a_bypass_cadre_asked_for_is_not_reported() {
        let (session, transport, mut events) = relaying_session(&[]);
        session
            .vendor_bypass()
            .launched_in(None, Some(&json!("bypassPermissions")));
        let out = relayed(&transport, &mut events, init("bypassPermissions")).await;
        assert!(
            out.iter().all(|e| e.kind != EventKind::Error),
            "a requested bypass was reported: {out:?}"
        );

        let (other, transport, mut events) = relaying_session(&[]);
        other
            .vendor_bypass()
            .launched_in(None, Some(&json!("default")));
        let out = relayed(&transport, &mut events, init("bypassPermissions")).await;
        assert!(out.iter().any(|e| e.kind == EventKind::Error), "{out:?}");
    }

    /// **Turning approvals back on takes the CLI out of its bypass**, and a failure refuses it: a
    /// session still bypassing after a person asked to be asked is the outcome this must not have.
    #[tokio::test]
    async fn leaving_no_approval_mode_tells_the_cli_default() {
        let (session, transport, _events) = relaying_session(&[]);
        session
            .vendor_bypass()
            .launched_in(None, Some(&json!("bypassPermissions")));
        let answer = answer_next(&transport, json!({ "ok": true }), None);
        session
            .set_approvals_bypassed(false)
            .await
            .expect("leave the bypass");
        answer.await.expect("the feeder task");
        let sent = transport.sent();
        assert_eq!(
            sent.last().unwrap()["params"]["value"],
            "default",
            "{sent:?}"
        );
        assert!(!session.vendor_bypass().active());

        // Back on: the session was launched in the bypass, so the CLI may re-enter it.
        let answer = answer_next(&transport, json!({ "ok": true }), None);
        session
            .set_approvals_bypassed(true)
            .await
            .expect("re-enter the bypass");
        answer.await.expect("the feeder task");
        assert_eq!(
            transport.sent().last().unwrap()["params"]["value"],
            "bypassPermissions"
        );
        assert!(session.vendor_bypass().active());

        // The host refuses with a JSON-RPC error, which is what a throwing `setPermissionMode` is.
        let feeder = Arc::clone(&transport);
        let written = transport.sent().len();
        let answer = tokio::spawn(async move {
            assert!(
                feeder.wrote(written + 1).await,
                "the control was never written"
            );
            let id = feeder.sent()[written]["id"].clone();
            feeder.feed(json!({ "jsonrpc": "2.0", "id": id,
                "error": { "code": -32000, "message": "permission mode is locked" } }));
        });
        let refused = session.set_approvals_bypassed(false).await;
        answer.await.expect("the feeder task");
        assert!(
            refused.is_err(),
            "a refused exit from the bypass must refuse the switch"
        );
        assert!(session.vendor_bypass().active());
    }

    /// **A bypass entry that timed out is still undone by the switch back to asking.** The CLI may
    /// have applied it; the reply was merely lost. (Raised by an independent review.)
    #[tokio::test(start_paused = true)]
    async fn a_timed_out_bypass_entry_is_still_left_on_the_way_out() {
        let (session, transport, _events) = relaying_session(&[]);
        session
            .vendor_bypass()
            .launched_in(None, Some(&json!("bypassPermissions")));
        let answer = answer_next(&transport, json!({ "ok": true }), None);
        session.set_approvals_bypassed(false).await.expect("leave");
        answer.await.expect("the feeder task");
        // Re-enter, and the host never answers: the 120 s bound passes in no real time.
        assert!(session.set_approvals_bypassed(true).await.is_err());
        assert!(
            session.vendor_bypass().active(),
            "an unanswered entry may have landed"
        );
        let before = transport.sent().len();
        let answer = answer_next(&transport, json!({ "ok": true }), None);
        session
            .set_approvals_bypassed(false)
            .await
            .expect("leave again");
        answer.await.expect("the feeder task");
        assert_eq!(
            transport.sent().len(),
            before + 1,
            "the way out must be said"
        );
        assert_eq!(
            transport.sent().last().unwrap()["params"]["value"],
            "default"
        );
    }

    /// **A host that does not report its launch mode is taken at the mode requested**, so an older
    /// host started in the bypass is still taken out of it.
    #[tokio::test]
    async fn a_host_that_does_not_say_is_taken_at_the_requested_mode() {
        let (session, transport, _events) = relaying_session(&[]);
        session
            .vendor_bypass()
            .launched_in(Some("bypassPermissions"), None);
        assert!(session.vendor_bypass().active());
        let answer = answer_next(&transport, json!({ "ok": true }), None);
        session.set_approvals_bypassed(false).await.expect("leave");
        answer.await.expect("the feeder task");
        assert_eq!(
            transport.sent().last().unwrap()["params"]["value"],
            "default"
        );

        // And a host that says `null` (a root downgrade reports the mode it used) is believed.
        let (asking, _transport, _events) = relaying_session(&[]);
        asking
            .vendor_bypass()
            .launched_in(Some("bypassPermissions"), Some(&json!("default")));
        assert!(!asking.vendor_bypass().active());
    }

    /// A session launched asking cannot enter the CLI's bypass (the CLI refuses it), so turning
    /// approvals off sends nothing and succeeds: CADRE's gate answers for it instead.
    #[tokio::test]
    async fn a_session_launched_asking_stays_with_cadres_gate() {
        let (session, transport, _events) = relaying_session(&[]);
        session
            .vendor_bypass()
            .launched_in(None, Some(&Value::Null));
        session
            .set_approvals_bypassed(true)
            .await
            .expect("falls back to CADRE's gate");
        session
            .set_approvals_bypassed(false)
            .await
            .expect("nothing to leave");
        assert!(transport.sent().is_empty(), "{:?}", transport.sent());
    }

    /// **The roster says which servers are the session's.** `normalize_claude` emits an
    /// `mcp_status` with no `origin`; the stamp is this driver's, and it was dropped in the port.
    #[tokio::test]
    async fn a_relayed_roster_says_which_servers_are_the_sessions() {
        let (_session, transport, mut events) = relaying_session(&["ours"]);
        let out = relayed(
            &transport,
            &mut events,
            json!({ "type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [
                { "name": "ours", "status": "connected" },
                { "name": "theirs", "status": "connected" },
            ]}),
        )
        .await;
        let roster = out
            .iter()
            .find(|e| e.kind == EventKind::McpStatus)
            .unwrap_or_else(|| panic!("no mcp_status among {out:?}"));
        let origin = |name: &str| {
            roster.data["servers"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["name"] == name))
                .map(|row| row["origin"].clone())
        };
        assert_eq!(origin("ours"), Some(json!("session")), "{roster:?}");
        assert_eq!(origin("theirs"), Some(json!("vendor")), "{roster:?}");
    }

    /// **A subagent is a subagent, not a bare status.** `normalize_claude` alone collapses
    /// `task_started` to `status { phase }`; the tracker over the stream is what the port dropped.
    #[tokio::test]
    async fn a_relayed_task_started_is_a_subagent_snapshot() {
        let (_session, transport, mut events) = relaying_session(&[]);
        let out = relayed(
            &transport,
            &mut events,
            json!({"type":"system","subtype":"task_started","task_id":"agent-1",
                   "tool_use_id":"toolu_spawn","description":"Simple addition question",
                   "subagent_type":"general-purpose","is_backgrounded":false,"spawn_depth":1,
                   "task_type":"local_agent","prompt":"What is 2+2?","session_id":"s","uuid":"u"}),
        )
        .await;
        assert!(
            out.iter().any(|e| e.kind == EventKind::Subagent),
            "no subagent snapshot among {out:?}"
        );
    }

    /// **`stop` is bounded when the host never answers `close`.** The courtesy close was awaited
    /// unbounded, so a stalled host hung shutdown before the kill. The outer timeout makes the
    /// unbounded version fail rather than hang the suite (paused clock: no real wait).
    #[tokio::test(start_paused = true)]
    async fn stop_does_not_wait_for_ever_on_a_silent_host() {
        let (session, _transport) = wedged_session();
        tokio::time::timeout(std::time::Duration::from_secs(60), session.stop())
            .await
            .expect("stop must not wait on a host that never answers close")
            .expect("stop");
    }

    /// **The event stream ends when the host does, while the session is still held.**
    ///
    /// The daemon keeps the session alive until the stream ends - its pump drains the stream, and
    /// only then is the `Session` dropped. The session used to hold a sink of its own "so the
    /// stream stays open", which made that a cycle: the stream could not end until the session
    /// went, and the session could not go until the stream ended. Every `cadre up` with a live
    /// Claude chat then hung on shutdown, and a host that died on its own left a chat that read
    /// `running` for ever.
    #[tokio::test]
    async fn the_event_stream_ends_when_the_host_exits_on_its_own() {
        let (_session, transport, mut events) = relaying_session(&[]);
        transport.end();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while events.recv().await.is_some() {}
        })
        .await;
        assert!(ended.is_ok(), "the stream outlived the host it reports on");
    }

    #[tokio::test]
    async fn host_eof_does_not_confirm_managed_claude_writer_exit() {
        let (session, transport, _events) = relaying_session(&[]);
        transport.end();
        assert!(session
            .wait_for_exit()
            .await
            .unwrap_err()
            .to_string()
            .contains("custody retained"));
    }

    #[tokio::test]
    async fn only_a_managed_writer_exit_receipt_confirms_shutdown() {
        let (session, transport, _events) = relaying_session(&[]);
        transport.feed(
            json!({ "jsonrpc": "2.0", "method": "writer_exit", "params": { "observed": true } }),
        );
        tokio::time::timeout(std::time::Duration::from_secs(1), session.wait_for_exit())
            .await
            .unwrap()
            .unwrap();
        transport.end();
        session.wait_for_exit().await.unwrap();
    }

    /// The same, through `stop`: what the daemon calls on shutdown and on every take-over.
    #[tokio::test(start_paused = true)]
    async fn the_event_stream_ends_after_stop() {
        let (session, _transport, mut events) = relaying_session(&[]);
        session.stop().await.expect("stop");
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while events.recv().await.is_some() {}
        })
        .await;
        assert!(ended.is_ok(), "stop left the event stream open");
    }

    /// An init frame with no mode is not a report. The SDK may omit it on some builds, and
    /// inventing a warning from an absent field would make every such session shout.
    #[test]
    fn a_frame_with_no_mode_is_not_reported() {
        assert!(gate_disabled_report(
            &json!({ "type": "system", "subtype": "init" }),
            false,
            false
        )
        .is_none());
    }
}
