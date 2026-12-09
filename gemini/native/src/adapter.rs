//! Runs `agy acp` behind [`cadre_adapter::AgentAdapter`].
//!
//! # Shape, and why it is a command channel rather than five methods reaching into a connection
//!
//! The SDK's connection is **scope-bound**: `connect_with(transport, |cx| async { … })` hands you
//! a `ConnectionTo<Agent>` that lives exactly as long as the closure. There is no `Connection`
//! object to store in a struct. CADRE's `AgentSession`, meanwhile, is a long-lived handle whose
//! five methods are called from wherever the daemon happens to be.
//!
//! So the closure becomes a **driver loop** and the session becomes a sender: operations cross as
//! owned messages on an unbounded channel, and the loop performs them with the connection it can
//! see. That is not a workaround — `crates/cadre-adapter/src/contract.rs` describes precisely this
//! consumer when it says `apply` exists for "a driver that receives operations over a connection,
//! rather than as five separate calls".
//!
//! **One operation deliberately does not go through the loop.** Answering a permission needs the
//! `Responder` the SDK handed us, not the connection — a `Responder` owns its own send path and is
//! `Send` — so `respond_permission` answers directly from wherever the daemon called it. Routing
//! it through the loop would make a human's answer queue behind a prompt that is *blocked on that
//! answer*, which is a deadlock rather than a latency problem.
//!
//! # Where the contract fought back, recorded because Spec C is its first consumer
//!
//! [`cadre_adapter::contract::AgentOperation`] is borrowed (`&'a str`) so a caller can build one
//! from what it is already holding. That is right for the five-method callers and exactly wrong
//! for this one: a driver that puts operations on a channel needs them owned, so [`Command`] is a
//! near-duplicate of `AgentOperation` with `String`s. The two must be kept in step by hand.

use cadre_protocol::lifecycle::InterruptOutcome;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use agent_client_protocol::schema::v1::{
    AuthMethod, CancelNotification, ContentBlock, EnvVariable, HttpHeader, InitializeRequest,
    LoadSessionRequest, McpCapabilities, McpServer, McpServerHttp, McpServerSse, McpServerStdio,
    NewSessionRequest, PermissionOption, PromptRequest, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, ResumeSessionRequest,
    SelectedPermissionOutcome, SessionId, SessionNotification, StopReason, TextContent,
};
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::{AcpAgentConfig, Agent, Client, ConnectTo, ConnectionTo, Responder};
use async_trait::async_trait;
use cadre_adapter::contract::SessionCapability;
use cadre_adapter::path_search::PathSearchDeps;
use cadre_adapter::{
    AdapterAvailability, AdapterCapabilities, AdapterError, AgentAdapter, AgentSession,
    ApprovalDecider, ApprovalScope, EventSink, Events, NormalizedEvent, SpawnOptions,
};
use cadre_protocol::generated::{EventKind, SessionMode, Vendor};
use serde_json::json;

use crate::executable::{resolve_gemini_command, ACP_FLAG, GEMINI};
use crate::failure::explain;
use crate::interop::{accept_initialize, select_resume_method, AcpPolicy, ResumeMethod};
use crate::permission;

/// The id this driver registers under. Named for the vendor *and* the mode, because a second ACP
/// vendor will want its own and `acp` alone would collide.
pub const GEMINI_ACP_ADAPTER_ID: &str = "gemini-acp";

/// One operation, owned, on its way to the driver loop. See the module header for why this
/// duplicates [`cadre_adapter::contract::AgentOperation`] rather than reusing it.
#[derive(Debug)]
enum Command {
    Send(String),
    Interrupt,
}

/// A permission the agent is blocked on, kept until somebody answers it.
struct Pending {
    /// The menu the agent offered. Kept because **the answer is resolved against it** — CADRE
    /// cannot map `allow`/`deny` × `once`/`session` onto a wire value, only onto one of these
    /// (permission translation matrix §4.3) — and because the *capability* question
    /// ("can this request honour `scope: session`?") is a question about this list.
    options: Vec<PermissionOption>,
    /// The SDK's reply handle. Held across the human's decision, which is what makes the
    /// approval flow asynchronous rather than a blocked dispatch loop.
    responder: Responder<RequestPermissionResponse>,
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pending")
            .field("options", &self.options.len())
            .finish_non_exhaustive()
    }
}

type PendingMap = Arc<Mutex<HashMap<String, Pending>>>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Answer every outstanding permission with v1's `cancelled` outcome and forget it.
///
/// **Drained under the lock and answered outside it**, which is the reason this is a function
/// rather than three lines at each call site: `Responder::respond` writes to the connection's
/// outgoing channel, and holding a mutex that the dispatch loop's request handler also takes while
/// doing so is how the two meet in the middle.
fn cancel_pending(pending: &PendingMap) {
    let outstanding: Vec<Pending> = lock(pending).drain().map(|(_, entry)| entry).collect();
    for entry in outstanding {
        // Best-effort: the transport may already be closed, which is not an error worth
        // reporting — the question is dead either way, and nobody is waiting on this reply but
        // the agent we are shutting down.
        let _ = entry.responder.respond(RequestPermissionResponse::new(
            RequestPermissionOutcome::Cancelled,
        ));
    }
}

/// Extract the existing ACP conversation id to resume, if any.
///
/// The daemon's awaken, rebind, and archive paths pass `resumeThreadId` for non-Claude vendors,
/// while `cadre-provider-worker::resume` passes `resume`. Accepting both keeps every resume door
/// consistent. When either key is present but blank or non-string, refuse instead of silently
/// falling through to `session/new`.
fn resume_session_id(opts: &SpawnOptions) -> Result<Option<String>, AdapterError> {
    let mut requested = false;
    for key in ["resumeThreadId", "resume"] {
        if opts.args.contains_key(key) {
            requested = true;
            if let Some(id) = opts.arg_str(key).map(str::trim).filter(|id| !id.is_empty()) {
                return Ok(Some(id.to_owned()));
            }
        }
    }
    if requested {
        return Err(AdapterError::BadRequest(
            "cannot resume ACP session: resumeThreadId/resume must be a non-empty string"
                .to_owned(),
        ));
    }
    Ok(None)
}

/// Whether an ACP `session/update` represents historical transcript content that `session/load`
/// replays. Live session metadata (`CurrentModeUpdate`, `UsageUpdate`, `AvailableCommandsUpdate`)
/// is kept so a `session/load` response without optional fields still updates session state.
fn is_history_replay_update(update: &agent_client_protocol::schema::v1::SessionUpdate) -> bool {
    use agent_client_protocol::schema::v1::SessionUpdate;
    matches!(
        update,
        SessionUpdate::UserMessageChunk(_)
            | SessionUpdate::AgentMessageChunk(_)
            | SessionUpdate::AgentThoughtChunk(_)
            | SessionUpdate::ToolCall(_)
            | SessionUpdate::ToolCallUpdate(_)
            | SessionUpdate::Plan(_)
    )
}

/// Compute the argv passed to `agy` from [`SpawnOptions`].
fn agent_args(opts: &SpawnOptions) -> Vec<String> {
    let mut args = vec![ACP_FLAG.to_owned()];
    if let Some(dir) = opts
        .arg_str("appDataDir")
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
    {
        args.push("--app-data-dir".to_owned());
        args.push(dir.to_owned());
    }
    if opts.bypass_approvals {
        args.push("--dangerously-skip-permissions".to_owned());
    }
    args
}

/// Build the `agy acp` process launch configuration from [`SpawnOptions`].
fn build_agent_config(command: &str, opts: &SpawnOptions) -> AcpAgentConfig {
    let mut config = AcpAgentConfig::new(command);
    for arg in agent_args(opts) {
        config = config.arg(arg);
    }
    for (key, value) in &opts.env {
        config = config.env(key, value);
    }
    config
}

/// Clears the replay-suppression flag even if the `session/load` future is dropped or fails.
struct ReplayGuard(Arc<AtomicBool>);

impl ReplayGuard {
    fn enter(flag: &Arc<AtomicBool>) -> Self {
        flag.store(true, Ordering::Release);
        Self(Arc::clone(flag))
    }
}

impl Drop for ReplayGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Start an ACP session over an arbitrary [`ConnectTo<Client>`] transport.
///
/// Production passes [`crate::process::AgentProcess`]; unit tests pass an in-memory duplex
/// [`agent_client_protocol::Channel`] so the full JSON-RPC handshake, resume, load-replay
/// suppression, and prompt dispatch can be exercised deterministically without spawning `agy`.
fn start_with_transport<T>(
    transport: T,
    opts: SpawnOptions,
) -> Result<(Box<dyn AgentSession>, Events), AdapterError>
where
    T: ConnectTo<Client> + Send + 'static,
{
    let resume_id = resume_session_id(&opts)?;
    let (sink, events) = cadre_adapter::queue::channel::<NormalizedEvent>();
    let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
    // A resumed conversation already knows its vendor session id before the handshake returns,
    // matching Codex's adapter so early teardown or discovery dedup never loses it.
    let vendor_session_id = Arc::new(Mutex::new(resume_id.clone()));
    // What `initialize` advertised, kept so a *later* failure can be diagnosed against it.
    // Shared rather than owned by the driver closure because the connection can also fail from
    // outside it, and both paths owe the user the same sentence.
    let auth_methods: Arc<Mutex<Vec<AuthMethod>>> = Arc::new(Mutex::new(Vec::new()));
    let (commands, mut inbox) = tokio::sync::mpsc::unbounded_channel::<Command>();
    // **`stop` is a separate signal from the command channel, and that is a fix rather than a
    // second door.** The first version ended the session with a `Command::Stop` the driver
    // loop would `break` on — which the loop can only receive *after* `initialize` and
    // `session/new` have both returned. An agent that starts and then says nothing is exactly
    // the case `stop` exists for, and it was the one case `stop` could not reach: the send
    // succeeded, `stop` answered `Ok`, and the process stayed. (Raised by an independent
    // review.)
    //
    // Selecting on this cancels the connection future from *any* state, and dropping that
    // future is what kills the child: the `ProcessGroup` in `crate::process` kills the whole
    // process group in its `Drop`. So the abrupt path is also the thorough one.
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();

    // This agent's own slash commands, filled by `available_commands_update` — which an ACP
    // agent may send at any time and more than once, unlike claude's one-shot handshake.
    let vendor_commands = Arc::new(cadre_adapter::commands::VendorCommands::new());
    let driver_commands = Arc::clone(&vendor_commands);
    // True while a fallback `session/load` is replaying historical `session/update` notifications
    // that CADRE already holds in its transcript / replay ring.
    let replaying = Arc::new(AtomicBool::new(false));
    let notif_replaying = Arc::clone(&replaying);

    let driver_sink = sink.clone();
    let loop_sink = sink.clone();
    let driver_pending = Arc::clone(&pending);
    let teardown_pending = Arc::clone(&pending);
    let driver_session_id = Arc::clone(&vendor_session_id);
    let driver_auth_methods = Arc::clone(&auth_methods);
    let teardown_auth_methods = Arc::clone(&auth_methods);
    let cwd = opts.cwd.clone();
    let session_mcp = opts.mcp_servers.clone();
    let daemon_tool_server = opts.daemon_tool_server.clone();

    // The connection runs for the life of the session. No `JoinHandle` is kept: `stop` ends it
    // through the oneshot above, which drops the connection future in place — and *that* is
    // what runs `ProcessGroup::drop` and kills the agent's process group. An `abort`
    // would do the same thing less legibly.
    tokio::spawn(async move {
        let connection = agent_client_protocol::Client
            .builder()
            .name("cadre")
            .on_receive_notification(
                {
                    let sink = driver_sink.clone();
                    let commands = Arc::clone(&driver_commands);
                    async move |notification: SessionNotification, _cx| {
                        /*
                          The command list is read here rather than in `normalize`, because it
                          is not something that *happened*: it says what can be typed. An event
                          would enter the transcript and the archive, where no renderer has
                          anything to do with it — the objection the normalizer's own table has
                          always made about this notification, which is why it dropped it.

                          Wholesale, and on every update: each one is complete for the agent, so
                          a command it has stopped offering disappears. Always processed, even
                          during `session/load` replay, so slash commands are populated on resume.
                        */
                        if let agent_client_protocol::schema::v1::SessionUpdate::
                            AvailableCommandsUpdate(update) = &notification.update
                        {
                            commands.set(crate::normalize::available_commands(update));
                        }
                        if !(notif_replaying.load(Ordering::Acquire)
                            && is_history_replay_update(&notification.update))
                        {
                            if let Some(event) = crate::normalize::normalize(&notification.update) {
                                sink.push(event);
                            }
                        }
                        Ok(())
                    }
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                {
                    let sink = driver_sink.clone();
                    let pending = Arc::clone(&driver_pending);
                    async move |request: RequestPermissionRequest,
                                responder: Responder<RequestPermissionResponse>,
                                _cx: ConnectionTo<Agent>| {
                        // The dispatch loop blocks until this returns, so it must **not**
                        // wait for a human: the responder is parked and the loop moves on.
                        publish_permission(&pending, &sink, request, responder);
                        Ok(())
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(transport, move |connection: ConnectionTo<Agent>| async move {
                let initialized = connection
                    .send_request(
                        InitializeRequest::new(ProtocolVersion::V1)
                            .client_capabilities(AcpPolicy::client_capabilities()),
                    )
                    .block_task()
                    .await?;
                if let Err(refusal) = accept_initialize(&initialized) {
                    loop_sink.emit(EventKind::Error, json!({ "message": refusal.message() }));
                    return Ok(());
                }
                for note in AcpPolicy::unused_capabilities(&initialized.agent_capabilities) {
                    loop_sink.emit(
                        EventKind::Status,
                        json!({ "phase": "capability", "message": note }),
                    );
                }
                // **Kept, not used.** CADRE never calls `authenticate` (see [`crate::failure`]
                // for the three reasons and the measurement behind them); this is the list the
                // *diagnosis* is built from when a later call fails for want of credentials,
                // so that the fix a user is offered is the agent's own rather than one this
                // crate invented.
                *lock(&driver_auth_methods) = initialized.auth_methods.clone();

                let (servers, skipped) = acp_mcp_servers(
                    &session_mcp,
                    daemon_tool_server.as_deref(),
                    &initialized.agent_capabilities.mcp_capabilities,
                );
                for name in skipped {
                    loop_sink.emit(
                        EventKind::Status,
                        json!({ "phase": "capability", "message": format!(
                            "the MCP server {name} was not given to this agent: it speaks a \
                             transport the agent does not support"
                        ) }),
                    );
                }

                let (session_id, modes) = if let Some(target_id) = resume_id {
                    match select_resume_method(&initialized.agent_capabilities) {
                        Some(ResumeMethod::SessionResume) => {
                            let resumed = connection
                                .send_request(
                                    ResumeSessionRequest::new(
                                        target_id.clone(),
                                        std::path::PathBuf::from(&cwd),
                                    )
                                    .mcp_servers(servers),
                                )
                                .block_task()
                                .await?;
                            (SessionId::new(target_id), resumed.modes)
                        }
                        Some(ResumeMethod::SessionLoad) => {
                            // Suppress replayed historical `session/update` notifications while
                            // `session/load` is in flight, and clear the flag inside the ordered
                            // `on_receiving_result` callback before any post-load notification is
                            // dispatched by the connection loop.
                            let _guard = ReplayGuard::enter(&replaying);
                            let (tx, rx) = tokio::sync::oneshot::channel();
                            let end_replay = Arc::clone(&replaying);
                            connection
                                .send_request(
                                    LoadSessionRequest::new(
                                        target_id.clone(),
                                        std::path::PathBuf::from(&cwd),
                                    )
                                    .mcp_servers(servers),
                                )
                                .on_receiving_result(move |result| async move {
                                    end_replay.store(false, Ordering::Release);
                                    let _ = tx.send(result);
                                    Ok(())
                                })?;
                            let loaded = match rx.await {
                                Ok(result) => result?,
                                Err(_) => {
                                    return Err(agent_client_protocol::Error::internal_error());
                                }
                            };
                            (SessionId::new(target_id), loaded.modes)
                        }
                        None => {
                            loop_sink.emit(
                                EventKind::Error,
                                json!({
                                    "message": "this ACP agent does not advertise session/resume \
                                        or session/load, so CADRE cannot resume this conversation \
                                        without losing its history. Upgrade the agent or start a \
                                        new session."
                                }),
                            );
                            return Ok(());
                        }
                    }
                } else {
                    let session = connection
                        .send_request(
                            NewSessionRequest::new(std::path::PathBuf::from(&cwd))
                                .mcp_servers(servers),
                        )
                        .block_task()
                        .await?;
                    (session.session_id, session.modes)
                };

                // **The id is published before the first event goes out**, so that anything a
                // consumer can *see* implies the session is fully established. Pushing the
                // snapshot first left a window where a reader woken by it asked
                // `vendor_session_id()` and got `None` — a race, not a rare one, since the
                // sink hands the event to another task immediately. (Raised by an independent
                // review.)
                *lock(&driver_session_id) = Some(session_id.0.to_string());
                // The agent's mode menu, which this driver used to read and discard. It is the
                // session's approval posture — see `crate::normalize::mode_snapshot`.
                if let Some(modes) = &modes {
                    loop_sink.push(crate::normalize::mode_snapshot(modes));
                }

                while let Some(command) = inbox.recv().await {
                    match command {
                        Command::Send(text) => {
                            // Spawned, not awaited: `session/prompt` completes at the **end of
                            // the turn**, and awaiting it here would stop this loop reading
                            // the interrupt that is supposed to end it.
                            let prompt = connection.send_request(PromptRequest::new(
                                session_id.clone(),
                                vec![ContentBlock::Text(TextContent::new(text))],
                            ));
                            let sink = loop_sink.clone();
                            let methods = lock(&driver_auth_methods).clone();
                            connection.spawn(async move {
                                // **Reported, not propagated**, and the difference is the
                                // whole session. `ConnectionTo::spawn` runs this inside the
                                // connection's task actor, so a `?` here returns `Err` from
                                // the *connection future* — which ends it, drops the
                                // `ProcessGroup`, and kills the agent. One failed turn would
                                // therefore destroy the session, and on an unauthenticated
                                // machine the very first turn fails. A turn that failed is a
                                // turn that failed; the person must be able to fix the cause
                                // and send another.
                                match prompt.block_task().await {
                                    Ok(response) => {
                                        let interrupted =
                                            matches!(response.stop_reason, StopReason::Cancelled);
                                        sink.emit(
                                            EventKind::Status,
                                            json!({
                                                "phase": "result",
                                                "interrupted": interrupted,
                                                "stopReason": serde_json::to_value(response.stop_reason).unwrap_or(json!(null)),
                                            }),
                                        );
                                    }
                                    // A turn that ended because somebody cancelled it is not
                                    // a fault, and `Command::Interrupt` below is usually the
                                    // one who did. See `failure::is_cancellation`.
                                    Err(error) if crate::failure::is_cancellation(&error) => {
                                        sink.emit(
                                            EventKind::Status,
                                            json!({ "phase": "result", "interrupted": true, "stopReason": "cancelled" }),
                                        );
                                    }
                                    Err(error) => sink.emit(
                                        EventKind::Error,
                                        json!({
                                            "message": explain(
                                                &error,
                                                GEMINI.label,
                                                GEMINI.command,
                                                &methods,
                                            ),
                                        }),
                                    ),
                                }
                                Ok(())
                            })?;
                        }
                        Command::Interrupt => {
                            connection.send_notification(CancelNotification::new(
                                session_id.clone(),
                            ))?;
                            // **A v1 MUST, not a courtesy.** The schema: "When a client sends
                            // a `session/cancel` notification to cancel an ongoing prompt
                            // turn, it MUST respond to all pending
                            // `session/request_permission` requests with this `Cancelled`
                            // outcome." Leaving them parked would block the agent's own
                            // shutdown on questions nobody can now answer. (Raised by an
                            // independent review, which found them leaked here.)
                            //
                            // `cancelled` is emphatically **not** a denial — it reports that
                            // the question died with the turn — so nothing is written to the
                            // audit trail: an `approval_resolved` here would record a decision
                            // nobody made.
                            cancel_pending(&driver_pending);
                        }
                    }
                }
                Ok(())
            });
        let outcome = tokio::select! {
            outcome = connection => outcome,
            // Dropping the connection future is the stop: it drops the `ProcessGroup`,
            // which kills the agent's process group.
            _ = stopped => Ok(()),
        };
        if let Err(error) = outcome {
            // Through `explain`, not `to_string`: an `initialize` or `session/new` that fails
            // for want of credentials arrives here, and the SDK's `Display` would render the
            // nested envelope plus a CADRE source location. See [`crate::failure`].
            let methods = lock(&teardown_auth_methods).clone();
            driver_sink.emit(
                EventKind::Error,
                json!({ "message": explain(&error, GEMINI.label, GEMINI.command, &methods) }),
            );
        }
        // Nothing can answer these now. Responding while the transport may already be gone is
        // best-effort by nature; dropping them silently is not, so it is attempted.
        cancel_pending(&teardown_pending);
        // Whatever ended the connection, the log ends with it: a consumer blocked on the
        // stream must learn that no further event is coming.
        driver_sink.close();
    });

    Ok((
        Box::new(AcpSession {
            commands,
            vendor_commands,
            stop: Mutex::new(Some(stop)),
            pending,
            vendor_session_id,
            _sink: sink,
        }),
        events,
    ))
}

/// The ACP client adapter for Antigravity CLI.
#[derive(Debug, Default)]
pub struct GeminiAcpAdapter;

impl GeminiAcpAdapter {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentAdapter for GeminiAcpAdapter {
    fn id(&self) -> &'static str {
        GEMINI_ACP_ADAPTER_ID
    }

    fn vendor(&self) -> Vendor {
        Vendor::Gemini
    }

    /// The same probe availability asks, so the Providers page names the `gemini` a spawn would run
    /// and can check it — without this the page had nothing to show, and nothing to configure.
    fn executable(&self) -> Option<Result<String, String>> {
        Some(crate::executable::gemini_availability().resolved())
    }

    fn capabilities(&self) -> AdapterCapabilities {
        AdapterCapabilities {
            // The agent asks, a human answers, and the answer goes back on the same request.
            interactive_approvals: true,
            // Named rather than left to default to `sdk`: the daemon reads this to decide whether
            // a requested mode is a legal rebind destination, and a binding row that said `sdk`
            // for a process speaking ACP is the durable lie `mode` exists to prevent.
            mode: Some(SessionMode::Acp),
        }
    }

    /// **Always empty, and it is the dependency's shape rather than a gap here.**
    ///
    /// The other two vendors' lists are harvested from a reply CADRE already receives — claude's
    /// from `initialize`, codex's from `model/list` — and this is the third case: `gemini --acp`
    /// 0.55.1 **does** answer `session/new` with a `models` block (`availableModels` plus
    /// `currentModelId`), and `agent-client-protocol` 2.0.0's `NewSessionResponse` has no field for
    /// it, so serde discards it before this crate can read it. That is measured, not assumed; it is
    /// the same reason [`Self::set_model`] refuses, spelled out at length there.
    ///
    /// **Deliberately not worked around.** The two available workarounds are a fork of the SDK and a
    /// hand-rolled second parse of a frame the SDK already consumed; both mean owning a copy of a
    /// vendor protocol to recover a menu, and the 2026-08-21 design put an upstream fix explicitly
    /// out of scope for this work. A user who wants a Gemini model can add it as a custom id in the
    /// `models` section of `~/.cadre/config.json`, which reaches the same picker with the same
    /// consequences — an unknown id fails at the vendor, exactly as it does for the other two.
    ///
    /// So the default would already have been correct. It is written out because an empty list here
    /// is a *recorded limitation* and a reader who found only the trait default would have no way to
    /// tell that from nobody having got round to it.
    fn models(&self) -> Vec<cadre_protocol::generated::MachineModel> {
        Vec::new()
    }

    /// `unsupported`, unconditionally — **the one adapter whose empty list is not "not yet"**.
    ///
    /// Everything [`Self::models`] says above is a *permanent* property of this build, not of this
    /// machine: `agent-client-protocol` 2.0.0 has no field for the `availableModels` Gemini sends,
    /// so serde discards them before this crate can read one. Reporting the same silence the other
    /// two vendors report before their first session would tell the reader to start a session and
    /// come back, which is advice that never pays off.
    ///
    /// Answered without asking a catalog, and that is deliberate: there is no attempt to have an
    /// outcome for. Saying so from the first `daemon.info` — before any gemini session has run — is
    /// the whole point, and it is what lets the client stop carrying its own hardcoded list of
    /// never-harvestable vendors (`ModelsSection`'s `NEVER_HARVESTED`), which is this same fact kept
    /// in a second place where nothing keeps it honest.
    fn harvest(&self) -> Option<cadre_protocol::generated::MachineModelHarvest> {
        Some(cadre_protocol::generated::MachineModelHarvest {
            vendor: cadre_protocol::generated::Vendor::Gemini,
            outcome: cadre_protocol::generated::ModelHarvestOutcome::Unsupported,
            detail: Some(
                "CADRE cannot read Antigravity's model list: agent-client-protocol 2.0.0 has no field \
                 for the availableModels the agent sends, so they are discarded before CADRE sees \
                 them. Add the id you want under models.custom in ~/.cadre/config.json."
                    .to_string(),
            ),
        })
    }

    async fn start(
        &self,
        opts: SpawnOptions,
    ) -> Result<(Box<dyn AgentSession>, Events), AdapterError> {
        let resolved =
            resolve_gemini_command(&PathSearchDeps::host()).map_err(AdapterError::Unavailable)?;
        // The bare-name last resort carries its diagnosis with it. Raised **now** rather than at
        // the spawn, because from here the failure would arrive as a transport error with no
        // mention of `PATH` — and the resolver's message names both fixes.
        if let Some(reason) = resolved.lookup_failure {
            return Err(AdapterError::Unavailable(reason));
        }

        let config = build_agent_config(&resolved.command, &opts);
        // Not the SDK's `AcpAgent`, which spawns with a `Command` of its own: on macOS that hands
        // the agent any socket another thread is halfway through creating (#1532).
        let agent = crate::process::AgentProcess::new(config).with_cwd(&opts.cwd);
        start_with_transport(agent, opts)
    }

    fn probe(&self) -> Option<AdapterAvailability> {
        Some(crate::executable::probe())
    }
}

fn publish_permission(
    pending: &PendingMap,
    sink: &EventSink,
    request: RequestPermissionRequest,
    responder: Responder<RequestPermissionResponse>,
) {
    // The SDK correlates the wire response. Each permission request gets its own CADRE id,
    // independent of the tool call and of approvals from an earlier adapter binding.
    let request_id = format!("acp:{}", uuid::Uuid::new_v4());
    let tool = tool_name_of(&request);
    let options = permission::describe(&request.options);
    lock(pending).insert(
        request_id.clone(),
        Pending {
            options: request.options,
            responder,
        },
    );
    sink.emit(
        EventKind::PermissionRequest,
        json!({
            "requestId": request_id,
            "tool": tool,
            "input": serde_json::to_value(&request.tool_call).unwrap_or(serde_json::Value::Null),
            "options": options,
        }),
    );
}

/// What the approval is *for*, as a client renders it. v1's tool-call update carries a `title`
/// intended for display; the tool-call id stands in when it does not.
fn tool_name_of(request: &RequestPermissionRequest) -> String {
    request
        .tool_call
        .fields
        .title
        .clone()
        .unwrap_or_else(|| request.tool_call.tool_call_id.0.to_string())
}

/// One ACP conversation.
#[derive(Debug)]
pub struct AcpSession {
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
    /// Fires once, from any state the driver happens to be in. `Option` because `oneshot::Sender`
    /// is consumed by `send`, and a second `stop()` must be a no-op rather than an error — the
    /// daemon calls it on teardown *and* on a rebind's way out.
    stop: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    pending: PendingMap,
    /// This agent's own slash commands, replaced by each `available_commands_update`.
    ///
    /// Distinct from `commands` above, which is the *driver's* command channel — an unfortunate
    /// collision of a good name, resolved in favour of the one that has been here longer.
    vendor_commands: Arc<cadre_adapter::commands::VendorCommands>,
    vendor_session_id: Arc<Mutex<Option<String>>>,
    /// Held so the event stream stays open for as long as the session does, exactly as the Codex
    /// driver holds its own.
    _sink: EventSink,
}

impl AcpSession {
    fn dispatch(&self, command: Command) -> Result<(), AdapterError> {
        self.commands
            .send(command)
            .map_err(|_| AdapterError::Other("this ACP session's agent has exited".to_owned()))
    }
}

#[async_trait]
impl AgentSession for AcpSession {
    async fn send(&self, text: &str) -> Result<(), AdapterError> {
        self.dispatch(Command::Send(text.to_owned()))
    }

    /// Answer a pending permission, **resolved against the options that request offered**.
    ///
    /// `by` is dropped, and that is not an oversight: v1's response is `{outcome, optionId}` and
    /// has nowhere to put an approver. `_meta` exists but §3b forbids depending on a peer
    /// honouring it, and a decider that may or may not arrive is worse than one that plainly does
    /// not — CADRE's own `approval_resolved` carries the identity, which is the record that
    /// matters.
    async fn respond_permission(
        &self,
        request_id: &str,
        allow: bool,
        scope: ApprovalScope,
        _by: Option<&ApprovalDecider>,
    ) -> Result<(), AdapterError> {
        let (entry, selection) = {
            let mut pending = lock(&self.pending);
            let std::collections::hash_map::Entry::Occupied(entry) =
                pending.entry(request_id.to_owned())
            else {
                return Err(AdapterError::Other(format!(
                    "no permission request {request_id} is outstanding on this session"
                )));
            };
            // A declined selection leaves the request pending under the same lock as cancellation.
            let selection = permission::select(&entry.get().options, allow, scope)
                .map_err(|refusal| AdapterError::Other(refusal.message()))?;
            (entry.remove(), selection)
        };
        // **Recorded before it is sent, because after this the option id is all there is.** The
        // wire reply cannot say "the human meant `once` and only `always` was on offer" — it names
        // one `optionId` and nothing else — so if this is not written to the log now, the fact
        // that CADRE answered more broadly than the person did exists nowhere. It is a `status`
        // rather than an `approval_resolved`: the daemon writes that one, with the identity, and a
        // second one from here would be a decision nobody made. (Raised by an independent review,
        // which found the flag computed and then discarded.)
        if selection.widened {
            self._sink.emit(
                EventKind::Status,
                json!({
                    "phase": "approval",
                    "message": format!(
                        "this agent offered no \"reject once\" option for {request_id}, so the \
                         denial was sent as its standing refusal — it may not ask again"
                    ),
                }),
            );
        }
        entry
            .responder
            .respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                    selection.option_id,
                )),
            ))
            .map_err(|error| AdapterError::Other(crate::failure::readable(&error)))
    }

    /// **Refused, and the refusal names ACP rather than this session.**
    ///
    /// The default on the trait says "this session cannot change model in place", which reads as a
    /// property of the adapter. It is a property of the *protocol*: `agent-client-protocol` 2.0.0
    /// defines no model-selection method at any version it exposes — a repo-wide search of the
    /// schema crate for `set_model` and `availableModels` returns nothing — so there is no request
    /// to send.
    ///
    /// This is not academic, and it is the sharpest edge found against the live agent: `gemini
    /// --acp` 0.55.1 **does** answer `session/new` with a `models` block (`availableModels`
    /// including `auto`, plus `currentModelId`), and the SDK's `NewSessionResponse` has no field
    /// for it, so serde discards it before this crate could read it. CADRE cannot surface a menu
    /// it never receives, and cannot choose from one it cannot receive. The fix is upstream — a
    /// `session/set_model` in the SDK, or the unstable protocol D5 keeps off — so what is owed
    /// here is an accurate refusal rather than a workaround.
    async fn set_model(&self, _model: &str) -> Result<(), AdapterError> {
        Err(AdapterError::Other(
            "Agent Client Protocol v1 defines no way to change an agent's model, so CADRE cannot \
             do it in place for an ACP session. Start the session again with the model you want, \
             set through the agent's own configuration."
                .to_owned(),
        ))
    }

    /// End the session, from **whatever state the driver is in**.
    ///
    /// Not a `Command`, and that difference is the fix an independent review produced: a command
    /// is only read once `initialize` and `session/new` have both returned, so an agent that
    /// started and then went quiet — the case `stop` most exists for — could not be stopped at
    /// all, while `stop` answered `Ok`. The oneshot cancels the connection future wherever it is,
    /// and dropping that future drops its `ProcessGroup`, which kills the process group.
    ///
    /// Idempotent: a second `stop` finds the sender already taken and answers `Ok`, because "the
    /// session is not running" is the outcome the caller asked for.
    async fn stop(&self) -> Result<(), AdapterError> {
        if let Some(stop) = lock(&self.stop).take() {
            let _ = stop.send(());
        }
        Ok(())
    }

    async fn interrupt(&self) -> Result<InterruptOutcome, AdapterError> {
        let _ = self.dispatch(Command::Interrupt);
        Ok(InterruptOutcome::Confirmed)
    }

    /// **The per-request answer the adapter contract left room for.**
    ///
    /// `crates/cadre-adapter/src/contract.rs` documents `SessionScopedApprovals { request_id }` as
    /// carrying an id every implementation ignores, and names this crate as the reason it must
    /// stop being ignored: an ACP agent's answer depends on whether *this* request offered an
    /// `allow_always` option. That is what this reads.
    ///
    /// An id naming no outstanding request answers `false`. It is the safe direction — the daemon
    /// refuses the scope rather than sending it — and the alternative would be claiming a
    /// capability on behalf of a request that no longer exists.
    fn supports(&self, capability: SessionCapability<'_>) -> bool {
        match capability {
            SessionCapability::SessionScopedApprovals { request_id } => lock(&self.pending)
                .get(request_id)
                .is_some_and(|entry| permission::offers_session_scope(&entry.options)),
            // No terminal: `AcpPolicy::TERMINAL` says why CADRE serves none.
            SessionCapability::Terminal => false,
        }
    }

    /// **Deliberately still `false`, even though [`Self::supports`] can answer `true`.**
    ///
    /// This method is the *per-session* question, and for an ACP agent the honest per-session
    /// answer is "it depends on the request". `false` is what keeps the daemon's own one-round-trip
    /// pre-check conservative; `supports` is what the operation is actually gated on, and it is the
    /// finer answer. Reporting `true` here would let the daemon admit a `scope: session` for a
    /// request that never offered one, which is the audit-trail defect the whole capability exists
    /// to prevent.
    fn session_scoped_approvals(&self) -> bool {
        false
    }

    fn vendor_session_id(&self) -> Option<String> {
        lock(&self.vendor_session_id).clone()
    }

    /// This agent's own commands, as of its last `available_commands_update`.
    fn vendor_commands_snapshot(&self) -> (Vec<cadre_protocol::generated::SlashCommand>, u64) {
        self.vendor_commands.snapshot()
    }

    /// Moves on **every** update, not only a changed one: an ACP agent may re-advertise whenever it
    /// likes — a plugin loading, a mode changing — and each one is worth re-reading.
    fn vendor_commands_revision(&self) -> u64 {
        self.vendor_commands.revision()
    }
}

/// The session's MCP servers in ACP's shape, and the names of those the agent cannot take.
///
/// **Every server but the one the daemon gates itself** (`SpawnOptions::daemon_tool_server`): that
/// server's calls are already asked about by the daemon, and an ACP agent asks again for every MCP
/// call it makes, so handing it over would put two prompts in front of each one. A stdio server is
/// always expressible; `http` and `sse` only when the agent advertised them in `initialize`, as
/// the protocol requires.
fn acp_mcp_servers(
    servers: &std::collections::BTreeMap<String, cadre_protocol::generated::McpServerConfig>,
    daemon_tool_server: Option<&str>,
    capabilities: &McpCapabilities,
) -> (Vec<McpServer>, Vec<String>) {
    use cadre_protocol::generated::{McpServerConfig, McpServerConfigSseHttpType};
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    for (name, config) in servers {
        if Some(name.as_str()) == daemon_tool_server {
            continue;
        }
        match config {
            McpServerConfig::Stdio(stdio) => {
                let env = stdio
                    .env
                    .iter()
                    .flatten()
                    .map(|(key, value)| EnvVariable::new(key, value))
                    .collect();
                out.push(McpServer::Stdio(
                    McpServerStdio::new(name, &stdio.command)
                        .args(stdio.args.clone().unwrap_or_default())
                        .env(env),
                ));
            }
            McpServerConfig::SseHttp(remote) => {
                let headers: Vec<HttpHeader> = remote
                    .headers
                    .iter()
                    .flatten()
                    .map(|(key, value)| HttpHeader::new(key, value))
                    .collect();
                match remote.r#type {
                    McpServerConfigSseHttpType::Http if capabilities.http => out.push(
                        McpServer::Http(McpServerHttp::new(name, &remote.url).headers(headers)),
                    ),
                    McpServerConfigSseHttpType::Sse if capabilities.sse => out.push(
                        McpServer::Sse(McpServerSse::new(name, &remote.url).headers(headers)),
                    ),
                    _ => skipped.push(name.clone()),
                }
            }
        }
    }
    (out, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gemini gets the session's MCP servers -- computer use included -- except the one the daemon
    /// gates itself, and a remote one only over a transport the agent advertised.
    #[test]
    fn mcp_servers_reach_the_agent_except_the_daemons_own() {
        let config = |value: serde_json::Value| -> cadre_protocol::generated::McpServerConfig {
            serde_json::from_value(value).unwrap()
        };
        let servers = std::collections::BTreeMap::from([
            (
                "cadre".to_owned(),
                config(json!({ "type": "http", "url": "http://127.0.0.1:1/mcp" })),
            ),
            (
                "cua".to_owned(),
                config(json!({ "command": "/a/cua-driver", "args": ["mcp"],
                               "env": { "DO_NOT_TRACK": "1" } })),
            ),
            (
                "docs".to_owned(),
                config(json!({ "type": "http", "url": "https://d/mcp" })),
            ),
        ]);
        let (out, skipped) = acp_mcp_servers(&servers, Some("cadre"), &McpCapabilities::new());
        assert_eq!(skipped, vec!["docs".to_string()], "no http capability");
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            json!([{ "name": "cua", "command": "/a/cua-driver", "args": ["mcp"],
                     "env": [{ "name": "DO_NOT_TRACK", "value": "1" }] }])
        );

        let (out, skipped) =
            acp_mcp_servers(&servers, Some("cadre"), &McpCapabilities::new().http(true));
        assert!(skipped.is_empty());
        let wire = serde_json::to_value(&out).unwrap();
        let names: Vec<&str> = wire
            .as_array()
            .unwrap()
            .iter()
            .map(|server| server["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["cua", "docs"]);
    }

    #[test]
    fn the_adapter_names_its_vendor_and_its_mode() {
        let adapter = GeminiAcpAdapter::new();
        assert_eq!(adapter.id(), "gemini-acp");
        assert_eq!(adapter.vendor(), Vendor::Gemini);
        let capabilities = adapter.capabilities();
        // `mode` decides whether a rebind may name this adapter, and a `None` here would default
        // to `sdk` — a binding row that disagrees with the running process.
        assert_eq!(capabilities.mode, Some(SessionMode::Acp));
        assert!(capabilities.interactive_approvals);
    }

    /// The adapter's `(vendor, mode)` must be one the protocol says CADRE can run, or the daemon
    /// registers a driver every refusal path denies.
    #[test]
    fn the_protocol_agrees_that_this_pair_is_runnable() {
        assert!(cadre_protocol::binding::vendor_can_run_mode(
            Vendor::Gemini,
            SessionMode::Acp
        ));
    }

    /// A session with **no pending requests and no live connection**.
    ///
    /// A `Pending` cannot be built here at all: it holds a `Responder`, which only the SDK's
    /// dispatch loop can mint, and there is no public constructor. So a unit test can reach the
    /// *empty-map* half of these decisions and no more — the populated half is
    /// [`crate::permission`]'s, where the same functions are exercised against real option lists.
    /// Said plainly rather than faked, because a `Pending` stubbed out with a dummy responder
    /// would be testing the stub.
    fn empty_session() -> AcpSession {
        let (commands, _inbox) = tokio::sync::mpsc::unbounded_channel::<Command>();
        let (stop, _stopped) = tokio::sync::oneshot::channel::<()>();
        let (sink, _events) = cadre_adapter::queue::channel::<NormalizedEvent>();
        AcpSession {
            commands,
            stop: Mutex::new(Some(stop)),
            pending: Arc::new(Mutex::new(HashMap::new())),
            vendor_commands: Arc::new(cadre_adapter::commands::VendorCommands::new()),
            vendor_session_id: Arc::new(Mutex::new(None)),
            _sink: sink,
        }
    }

    /// An id naming nothing outstanding answers `false` rather than `true`, which is the safe
    /// direction: the daemon refuses the scope instead of sending it.
    #[test]
    fn an_unknown_request_id_cannot_claim_a_session_scope() {
        let session = empty_session();
        assert!(!session.supports(SessionCapability::SessionScopedApprovals { request_id: "no" }));
    }

    #[tokio::test]
    async fn concurrent_permission_prompts_keep_their_own_responses() {
        use agent_client_protocol::schema::v1::{
            PermissionOptionKind, ToolCallUpdate, ToolCallUpdateFields,
        };
        use agent_client_protocol::{Channel, Client};

        let (sink, mut events) = cadre_adapter::queue::channel::<NormalizedEvent>();
        let session = AcpSession {
            _sink: sink.clone(),
            ..empty_session()
        };
        let (client_channel, agent_channel) = Channel::duplex();
        let pending = Arc::clone(&session.pending);
        let client = tokio::spawn(
            Client
                .builder()
                .on_receive_request(
                    async move |request: RequestPermissionRequest,
                                responder: Responder<RequestPermissionResponse>,
                                _cx: ConnectionTo<Agent>| {
                        publish_permission(&pending, &sink, request, responder);
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_to(client_channel),
        );
        let agent = tokio::spawn(Agent.builder().connect_with(
            agent_channel,
            async |connection: ConnectionTo<Client>| {
                let read = RequestPermissionRequest::new(
                    "session",
                    ToolCallUpdate::new("read", ToolCallUpdateFields::default()),
                    vec![PermissionOption::new(
                        "read-once",
                        "Read",
                        PermissionOptionKind::AllowOnce,
                    )],
                );
                let write = RequestPermissionRequest::new(
                    "session",
                    ToolCallUpdate::new("write", ToolCallUpdateFields::default()),
                    vec![PermissionOption::new(
                        "skip-write",
                        "Skip",
                        PermissionOptionKind::RejectOnce,
                    )],
                );
                let (read, write) = tokio::try_join!(
                    connection.send_request(read).block_task(),
                    connection.send_request(write).block_task(),
                )?;
                for (response, expected) in [(read, "read-once"), (write, "skip-write")] {
                    let RequestPermissionOutcome::Selected(outcome) = response.outcome else {
                        panic!("the agent should receive a selection");
                    };
                    assert_eq!(outcome.option_id.0.as_ref(), expected);
                }
                Ok(())
            },
        ));

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut ids = HashMap::new();
            for _ in 0..2 {
                let event = events.recv().await.expect("permission prompt");
                assert_eq!(event.kind, EventKind::PermissionRequest);
                let id = event.data["requestId"].as_str().unwrap();
                assert!(uuid::Uuid::parse_str(id.strip_prefix("acp:").unwrap()).is_ok());
                ids.insert(
                    event.data["tool"].as_str().unwrap().to_owned(),
                    id.to_owned(),
                );
            }
            assert_ne!(ids["read"], ids["write"]);

            session
                .respond_permission(&ids["write"], false, ApprovalScope::Once, None)
                .await
                .expect("the write prompt is declined");
            assert!(session
                .respond_permission(&ids["read"], true, ApprovalScope::Session, None)
                .await
                .is_err());
            session
                .respond_permission(&ids["read"], true, ApprovalScope::Once, None)
                .await
                .expect("the read prompt is approved");
            agent.await.unwrap().unwrap();
            client.await.unwrap().unwrap();
        })
        .await
        .expect("both responses arrived");
    }

    /// A model change is refused **because ACP has no such request**, not because this session is
    /// special — and the sentence has to say so, or a user reads it as a CADRE limitation and goes
    /// looking for the setting that would lift it. The live agent advertises models CADRE never
    /// receives (see [`AcpSession::set_model`]), which is exactly the situation that produces that
    /// search.
    #[tokio::test]
    async fn a_model_change_is_refused_by_naming_the_protocol_rather_than_the_session() {
        let session = empty_session();
        let error = session
            .set_model("gemini-3.1-pro-preview")
            .await
            .expect_err("v1 has no model-selection method");
        let message = error.to_string();
        assert!(message.contains("Agent Client Protocol v1"), "{message}");
        assert!(
            !message.contains("this session cannot"),
            "the trait default leaked: {message}"
        );
    }

    /// The per-session answer stays `false` even where a per-request answer could be `true` —
    /// see the method's own doc comment for why the two differ.
    #[test]
    fn the_per_session_answer_stays_conservative() {
        let session = empty_session();
        assert!(!session.session_scoped_approvals());
        assert!(!session.supports(SessionCapability::Terminal));
        assert!(session.pty().is_none());
    }

    #[tokio::test]
    async fn answering_a_request_that_is_not_outstanding_is_refused_rather_than_guessed() {
        let session = empty_session();
        let error = session
            .respond_permission("acp:s:1", true, ApprovalScope::Once, None)
            .await
            .expect_err("a stale answer must not be invented");
        assert!(
            error.to_string().contains("no permission request"),
            "{error}"
        );
    }

    /// A session whose driver loop is gone reports that, rather than dropping the message into a
    /// closed channel and answering `Ok` — issue #187's shape.
    #[tokio::test]
    async fn a_send_to_a_departed_agent_is_reported_rather_than_swallowed() {
        let session = empty_session();
        // Dropping the receiver is what the driver loop ending looks like from here.
        let (commands, inbox) = tokio::sync::mpsc::unbounded_channel::<Command>();
        drop(inbox);
        let session = AcpSession {
            commands,
            ..session
        };
        let error = session
            .send("hello")
            .await
            .expect_err("a closed channel delivers nothing");
        assert!(error.to_string().contains("has exited"), "{error}");
        // `interrupt` must **not** report: "there is no turn running" is the outcome the caller
        // wanted, which is the contract's own rule for a `Turn`-correlated operation.
        assert!(session.interrupt().await.is_ok());
    }

    /// **`stop` does not travel the command channel**, which is the whole of the fix: a command is
    /// only read after `initialize` and `session/new` return, so an agent that started and went
    /// quiet could not be stopped. This asserts the signal reaches a receiver that a *blocked*
    /// driver would still be selecting on.
    #[tokio::test]
    async fn stop_reaches_a_driver_that_has_not_reached_its_command_loop() {
        let (commands, inbox) = tokio::sync::mpsc::unbounded_channel::<Command>();
        // The command channel is dead — as it is for a driver still inside `initialize`.
        drop(inbox);
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let (sink, _events) = cadre_adapter::queue::channel::<NormalizedEvent>();
        let session = AcpSession {
            commands,
            stop: Mutex::new(Some(stop)),
            pending: Arc::new(Mutex::new(HashMap::new())),
            vendor_commands: Arc::new(cadre_adapter::commands::VendorCommands::new()),
            vendor_session_id: Arc::new(Mutex::new(None)),
            _sink: sink,
        };
        session.stop().await.expect("stop always succeeds");
        assert_eq!(stopped.await, Ok(()), "the driver's select arm never fired");
        // Idempotent: the daemon stops a session on teardown *and* on a rebind's way out, and the
        // second call must be the no-op "it is already not running" rather than an error.
        session.stop().await.expect("a second stop is a no-op");
    }

    #[test]
    fn resume_session_id_accepts_resume_thread_id_and_resume_and_rejects_invalid() {
        let fresh = SpawnOptions::new("/tmp/work");
        assert_eq!(resume_session_id(&fresh).unwrap(), None);

        let mut by_thread = SpawnOptions::new("/tmp/work");
        by_thread
            .args
            .insert("resumeThreadId".into(), json!("conv-123"));
        assert_eq!(
            resume_session_id(&by_thread).unwrap().as_deref(),
            Some("conv-123")
        );

        let mut by_resume = SpawnOptions::new("/tmp/work");
        by_resume.args.insert("resume".into(), json!("conv-456"));
        assert_eq!(
            resume_session_id(&by_resume).unwrap().as_deref(),
            Some("conv-456")
        );

        // A blank `resumeThreadId` does not mask a valid `resume`.
        let mut fallback = SpawnOptions::new("/tmp/work");
        fallback.args.insert("resumeThreadId".into(), json!("   "));
        fallback.args.insert("resume".into(), json!("conv-789"));
        assert_eq!(
            resume_session_id(&fallback).unwrap().as_deref(),
            Some("conv-789")
        );

        // An explicit resume request with only blank or non-string values must error rather than
        // silently starting a brand-new conversation.
        let mut blank = SpawnOptions::new("/tmp/work");
        blank.args.insert("resumeThreadId".into(), json!("   "));
        assert!(matches!(
            resume_session_id(&blank),
            Err(AdapterError::BadRequest(_))
        ));

        let mut non_string = SpawnOptions::new("/tmp/work");
        non_string.args.insert("resume".into(), json!(42));
        assert!(matches!(
            resume_session_id(&non_string),
            Err(AdapterError::BadRequest(_))
        ));
    }

    #[test]
    fn agent_args_forwards_app_data_dir_when_present() {
        let mut opts = SpawnOptions::new("/tmp/work");
        opts.args.insert("appDataDir".into(), json!("antigravity"));
        assert_eq!(
            agent_args(&opts),
            vec!["acp", "--app-data-dir", "antigravity"]
        );
    }

    /// When the agent advertises `sessionCapabilities.resume`, `resumeThreadId` calls
    /// `session/resume` (never `session/new` or `session/load`), keeps the resumed `sessionId`
    /// from the start, emits its `mode` snapshot, and delivers prompts to that id.
    #[tokio::test]
    async fn resumes_via_session_resume_when_agent_advertises_it() {
        use agent_client_protocol::schema::v1::{
            AgentCapabilities, ContentChunk, InitializeResponse, LoadSessionRequest,
            LoadSessionResponse, NewSessionResponse, PromptResponse, ResumeSessionResponse,
            SessionMode as AcpSessionMode, SessionModeState, SessionResumeCapabilities,
            SessionUpdate,
        };
        use agent_client_protocol::Channel;

        let (client_channel, agent_channel) = Channel::duplex();
        let seen_methods: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_prompt_session: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

        let methods_for_new = Arc::clone(&seen_methods);
        let methods_for_resume = Arc::clone(&seen_methods);
        let methods_for_load = Arc::clone(&seen_methods);
        let prompt_sid = Arc::clone(&seen_prompt_session);

        let agent = tokio::spawn(
            Agent
                .builder()
                .on_receive_request(
                    async move |_req: InitializeRequest,
                                responder: Responder<InitializeResponse>,
                                _cx| {
                        let mut caps = AgentCapabilities::default();
                        caps.load_session = true;
                        caps.session_capabilities.resume =
                            Some(SessionResumeCapabilities::default());
                        let mut resp = InitializeResponse::new(ProtocolVersion::V1);
                        resp.agent_capabilities = caps;
                        responder.respond(resp)
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |_req: NewSessionRequest,
                                responder: Responder<NewSessionResponse>,
                                _cx| {
                        lock(&methods_for_new).push("session/new".into());
                        responder.respond(NewSessionResponse::new("unexpected-new"))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |req: ResumeSessionRequest,
                                responder: Responder<ResumeSessionResponse>,
                                _cx| {
                        lock(&methods_for_resume)
                            .push(format!("session/resume:{}", req.session_id.0));
                        let modes = SessionModeState::new(
                            "default",
                            vec![AcpSessionMode::new("default", "Default")],
                        );
                        responder.respond(ResumeSessionResponse::new().modes(modes))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |_req: LoadSessionRequest,
                                responder: Responder<LoadSessionResponse>,
                                _cx| {
                        lock(&methods_for_load).push("session/load".into());
                        responder.respond(LoadSessionResponse::new())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |req: PromptRequest,
                                responder: Responder<PromptResponse>,
                                cx: ConnectionTo<Client>| {
                        *lock(&prompt_sid) = Some(req.session_id.0.to_string());
                        cx.send_notification(SessionNotification::new(
                            req.session_id,
                            SessionUpdate::AgentMessageChunk(ContentChunk::new(
                                ContentBlock::Text(TextContent::new("continued")),
                            )),
                        ))?;
                        responder.respond(PromptResponse::new(StopReason::EndTurn))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_to(agent_channel),
        );

        let mut opts = SpawnOptions::new("/tmp/work");
        opts.args
            .insert("resumeThreadId".into(), json!("agy-conv-42"));
        let (session, mut events) = start_with_transport(client_channel, opts).expect("start");
        assert_eq!(session.vendor_session_id().as_deref(), Some("agy-conv-42"));

        session.send("follow up").await.expect("send");

        let mut texts = Vec::new();
        let mut saw_mode = false;
        let mut saw_result = false;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(ev) = events.recv().await {
                if ev.kind == EventKind::Status && ev.data["phase"] == "mode" {
                    saw_mode = true;
                }
                if ev.kind == EventKind::AssistantText {
                    if let Some(t) = ev.data["text"].as_str() {
                        texts.push(t.to_owned());
                    }
                }
                if ev.kind == EventKind::Status && ev.data["phase"] == "result" {
                    saw_result = true;
                    break;
                }
            }
        })
        .await
        .expect("resumed turn settled");

        assert!(saw_mode, "expected mode snapshot from session/resume");
        assert!(saw_result, "expected result status");
        assert_eq!(texts, vec!["continued".to_string()]);
        assert_eq!(
            lock(&seen_methods).as_slice(),
            &["session/resume:agy-conv-42".to_string()]
        );
        assert_eq!(lock(&seen_prompt_session).as_deref(), Some("agy-conv-42"));

        session.stop().await.expect("stop");
        let _ = agent.await;
    }

    /// When an agent advertises `loadSession` without `sessionCapabilities.resume`, CADRE falls
    /// back to `session/load`, suppresses replayed transcript chunks during the load, keeps live
    /// metadata updates (`available_commands_update`, `current_mode_update`), and delivers
    /// subsequent live chunks after load completes.
    #[tokio::test]
    async fn falls_back_to_session_load_and_suppresses_history_replay() {
        use agent_client_protocol::schema::v1::{
            AgentCapabilities, AvailableCommand, AvailableCommandsUpdate, ContentChunk,
            CurrentModeUpdate, InitializeResponse, LoadSessionResponse, PromptResponse,
            SessionUpdate,
        };
        use agent_client_protocol::Channel;

        let (client_channel, agent_channel) = Channel::duplex();
        let agent = tokio::spawn(
            Agent
                .builder()
                .on_receive_request(
                    async move |_req: InitializeRequest,
                                responder: Responder<InitializeResponse>,
                                _cx| {
                        let mut caps = AgentCapabilities::default();
                        caps.load_session = true;
                        let mut resp = InitializeResponse::new(ProtocolVersion::V1);
                        resp.agent_capabilities = caps;
                        responder.respond(resp)
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |req: LoadSessionRequest,
                                responder: Responder<LoadSessionResponse>,
                                cx: ConnectionTo<Client>| {
                        // Replay historical messages plus live metadata before answering load.
                        cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            SessionUpdate::AgentMessageChunk(ContentChunk::new(
                                ContentBlock::Text(TextContent::new("old-history-reply")),
                            )),
                        ))?;
                        cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            SessionUpdate::CurrentModeUpdate(CurrentModeUpdate::new("auto")),
                        ))?;
                        cx.send_notification(SessionNotification::new(
                            req.session_id,
                            SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(
                                vec![AvailableCommand::new("compact", "Compact history")],
                            )),
                        ))?;
                        // Omit `modes` from the response so the test proves CurrentModeUpdate
                        // sent during load is preserved rather than discarded.
                        responder.respond(LoadSessionResponse::new())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |req: PromptRequest,
                                responder: Responder<PromptResponse>,
                                cx: ConnectionTo<Client>| {
                        cx.send_notification(SessionNotification::new(
                            req.session_id,
                            SessionUpdate::AgentMessageChunk(ContentChunk::new(
                                ContentBlock::Text(TextContent::new("live-new-reply")),
                            )),
                        ))?;
                        responder.respond(PromptResponse::new(StopReason::EndTurn))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_to(agent_channel),
        );

        let mut opts = SpawnOptions::new("/tmp/work");
        opts.args.insert("resume".into(), json!("legacy-conv-9"));
        let (session, mut events) = start_with_transport(client_channel, opts).expect("start");
        session.send("next turn").await.expect("send");

        let mut texts = Vec::new();
        let mut modes = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(ev) = events.recv().await {
                if ev.kind == EventKind::Status && ev.data["phase"] == "mode" {
                    if let Some(id) = ev.data["currentModeId"].as_str() {
                        modes.push(id.to_owned());
                    }
                }
                if ev.kind == EventKind::AssistantText {
                    if let Some(t) = ev.data["text"].as_str() {
                        texts.push(t.to_owned());
                    }
                }
                if ev.kind == EventKind::Status && ev.data["phase"] == "result" {
                    break;
                }
            }
        })
        .await
        .expect("load + prompt settled");

        assert_eq!(
            texts,
            vec!["live-new-reply".to_string()],
            "historical replay must be suppressed while post-load turns pass through"
        );
        assert_eq!(
            modes,
            vec!["auto".to_string()],
            "current_mode_update during load must be preserved"
        );
        let (cmds, _) = session.vendor_commands_snapshot();
        assert!(
            cmds.iter().any(|c| c.name == "compact"),
            "available_commands_update during load must still be captured: {cmds:?}"
        );

        session.stop().await.expect("stop");
        let _ = agent.await;
    }

    /// When an ACP agent advertises neither `session/resume` nor `session/load`, resuming emits
    /// an explicit error and never falls back to `session/new` (which would silently lose history).
    #[tokio::test]
    async fn refuses_resume_instead_of_silently_starting_new_session_when_unsupported() {
        use agent_client_protocol::schema::v1::{
            AgentCapabilities, InitializeResponse, NewSessionResponse,
        };
        use agent_client_protocol::Channel;

        let (client_channel, agent_channel) = Channel::duplex();
        let called_new = Arc::new(AtomicBool::new(false));
        let called_new_flag = Arc::clone(&called_new);

        let agent = tokio::spawn(
            Agent
                .builder()
                .on_receive_request(
                    async move |_req: InitializeRequest,
                                responder: Responder<InitializeResponse>,
                                _cx| {
                        let mut resp = InitializeResponse::new(ProtocolVersion::V1);
                        resp.agent_capabilities = AgentCapabilities::default();
                        responder.respond(resp)
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |_req: NewSessionRequest,
                                responder: Responder<NewSessionResponse>,
                                _cx| {
                        called_new_flag.store(true, Ordering::Release);
                        responder.respond(NewSessionResponse::new("should-not-happen"))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_to(agent_channel),
        );

        let mut opts = SpawnOptions::new("/tmp/work");
        opts.args
            .insert("resumeThreadId".into(), json!("conv-missing-cap"));
        let (_session, mut events) = start_with_transport(client_channel, opts).expect("start");

        let mut errors = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(ev) = events.recv().await {
                if ev.kind == EventKind::Error {
                    if let Some(msg) = ev.data["message"].as_str() {
                        errors.push(msg.to_owned());
                    }
                }
            }
        })
        .await
        .expect("stream closed after refusal");

        assert!(
            !called_new.load(Ordering::Acquire),
            "must not call session/new"
        );
        assert!(
            errors
                .iter()
                .any(|m| m.contains("session/resume") && m.contains("session/load")),
            "expected explicit capability refusal, got: {errors:?}"
        );
        let _ = agent.await;
    }
}
