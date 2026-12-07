//! The `codex-app-server` adapter: the handshake, the turn, and the two approval reply dialects.

use cadre_protocol::lifecycle::{InterruptOutcome, SteerOutcome, SUBAGENT_ID_KEY};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use cadre_protocol::generated::{EventKind, Vendor};
use serde_json::{json, Value};

use super::contract;
use super::mcp;
use super::normalize::{
    normalize_app_server_notification, normalize_child_notification, notification_thread,
};
use cadre_adapter::availability::AdapterAvailability;
use cadre_adapter::codex::executable::{
    codex_app_server_env, codex_availability, resolve_codex_app_server_command,
    CodexAppServerCommand, CODEX_PATH_ENV,
};
// The generic half lives in `cadre_adapter::jsonrpc` since the Claude host needed it too; the Codex module
// re-exports these, so the path here names where the code actually is.
use cadre_adapter::jsonrpc::{
    is_approval_method, ClientHandlers, JsonRpcClient, ScriptedTransport, Transport,
};
use cadre_adapter::path_search::{PathSearchDeps, Platform};
use cadre_adapter::queue::{self, Events};
use cadre_adapter::types::{
    AdapterCapabilities, AdapterError, AgentAdapter, AgentSession, ApprovalDecider, ApprovalScope,
    SpawnOptions,
};
use cadre_adapter::version::VersionProbe;

/// How a session's transport is created. Production spawns `codex app-server`.
pub enum Connect {
    Spawn,
    /// Test seam: a transport handed in, so a whole session can be driven without the vendor CLI.
    Scripted(Arc<ScriptedTransport>),
}

impl std::fmt::Debug for Connect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn => f.write_str("Connect::Spawn"),
            Self::Scripted(_) => f.write_str("Connect::Scripted"),
        }
    }
}

#[derive(Debug)]
pub struct CodexAppServerAdapter {
    connect: Connect,
    /// Test seam: the process-wide [`VersionProbe`] unless one is handed in, so a scripted session
    /// can be asked what it reports without spawning `codex --version`.
    versions: Option<Arc<VersionProbe>>,
    /// The executable a scripted session should report on. `Connect::Spawn` learns it from the
    /// resolution instead, so production never has to be told.
    version_of: Option<String>,
    /// Test seam. `None` uses the process-wide [`cadre_adapter::models::model_catalog`].
    models: Option<Arc<cadre_adapter::models::ModelCatalog>>,
}

impl Default for CodexAppServerAdapter {
    fn default() -> Self {
        Self {
            connect: Connect::Spawn,
            versions: None,
            version_of: None,
            models: None,
        }
    }
}

impl CodexAppServerAdapter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn scripted(transport: Arc<ScriptedTransport>) -> Self {
        Self {
            connect: Connect::Scripted(transport),
            ..Self::default()
        }
    }

    /// Report the version of `executable` through `probe` rather than through the process-wide one.
    #[must_use]
    pub fn with_versions(
        mut self,
        probe: Arc<VersionProbe>,
        executable: impl Into<String>,
    ) -> Self {
        self.versions = Some(probe);
        self.version_of = Some(executable.into());
        self
    }

    /// Harvest models into `catalog` rather than into the process-wide one.
    #[must_use]
    pub fn with_models(mut self, catalog: Arc<cadre_adapter::models::ModelCatalog>) -> Self {
        self.models = Some(catalog);
        self
    }

    fn catalog(&self) -> Arc<cadre_adapter::models::ModelCatalog> {
        match &self.models {
            Some(catalog) => Arc::clone(catalog),
            None => cadre_adapter::models::model_catalog(),
        }
    }

    /// The one channel the version fact travels on. `await`ed inline at session start rather than
    /// spawned: the memo makes it free after the first session, and an event that races the first
    /// turn is an event a transcript reader finds in the wrong place.
    async fn report_version(&self, sink: &cadre_adapter::queue::EventSink, executable: &str) {
        let found = match &self.versions {
            Some(probe) => probe.of(executable).await,
            None => cadre_adapter::version::version_probe().of(executable).await,
        };
        sink.emit(
            EventKind::Status,
            cadre_adapter::version::VersionReport::new("codex", found, contract::RECORDED_AGAINST)
                .status_event(),
        );
    }
}

#[async_trait]
impl AgentAdapter for CodexAppServerAdapter {
    fn id(&self) -> &'static str {
        "codex-app-server"
    }

    fn vendor(&self) -> Vendor {
        Vendor::Codex
    }

    fn capabilities(&self) -> AdapterCapabilities {
        AdapterCapabilities {
            interactive_approvals: true,
            mode: None,
        }
    }

    /// The `codex` this adapter would spawn, resolved without spawning it.
    fn probe(&self) -> Option<AdapterAvailability> {
        Some(codex_availability().check())
    }

    /// The `codex` this adapter would start.
    ///
    /// **A scripted adapter reports what it was told to**, and only that: `with_versions` names an
    /// executable for a session that spawns nothing, and a test double reaching into the host's
    /// `PATH` would make a suite's answer depend on the machine running it.
    fn executable(&self) -> Option<Result<String, String>> {
        Some(match &self.version_of {
            Some(path) => Ok(path.clone()),
            None => codex_availability().resolved(),
        })
    }

    /// Whatever the last codex session on this machine learned from `model/list`. Never a probe —
    /// see [`cadre_adapter::models`].
    fn models(&self) -> Vec<cadre_protocol::generated::MachineModel> {
        self.catalog().for_vendor(Vendor::Codex)
    }

    /// What became of the last harvest, so an empty [`Self::models`] can be read for what it is.
    ///
    /// Codex had the worst of the three swallows: a timeout became `Vec::new()` through
    /// `unwrap_or_default`, an RPC error broke the pagination loop and discarded the pages, and both
    /// then reached `ModelCatalog::record`, which drops an empty list on purpose. Three separate
    /// failures, one indistinguishable silence.
    fn harvest(&self) -> Option<cadre_protocol::generated::MachineModelHarvest> {
        self.catalog().harvest_of(Vendor::Codex)
    }

    /// Start a `codex app-server` for its `model/list` alone, file the answer, and stop it.
    ///
    /// The same harvest a session runs after its handshake ([`harvest_codex_models`]), without a
    /// thread: `initialize`, `initialized`, `model/list`, close. Measured at 0.13s against
    /// codex-cli 0.162.1, locally and with no credential, so the daemon can ask at start and on every
    /// Refresh instead of waiting for the first session to — CADRE keeps no model table of its own.
    ///
    /// The stamp is taken **before** the spawn, for the reason the claude adapter gives: a list from
    /// an old build filed under a new build's identity would read as current for ever.
    async fn refresh_models(&self) -> cadre_protocol::generated::ModelHarvestOutcome {
        use cadre_protocol::generated::ModelHarvestOutcome;

        let catalog = self.catalog();
        // Resolved and stamped **before** the spawn, by the same resolver `spawn_app_server` uses, so
        // the key is the string a session would file under and the stamp is of the binary that is
        // about to answer.
        let executable = match &self.connect {
            Connect::Scripted(_) => self.version_of.clone(),
            Connect::Spawn => self.version_of.clone().or_else(|| {
                cadre_adapter::codex::executable::resolve_codex_app_server_command(
                    &PathSearchDeps::host(),
                )
                .ok()
                .map(|resolved| resolved.command)
            }),
        }
        .unwrap_or_else(|| "codex".to_string());
        let stamp = catalog.stamp_of(&executable);
        let transport: Arc<dyn Transport> = match &self.connect {
            Connect::Scripted(scripted) => Arc::clone(scripted) as Arc<dyn Transport>,
            Connect::Spawn => match spawn_app_server(&SpawnOptions::new(".")) {
                Ok((transport, _command)) => transport,
                Err(err) => {
                    catalog.record_outcome(
                        Vendor::Codex,
                        ModelHarvestOutcome::VendorError,
                        Some(format!("CADRE cannot start codex on this machine: {err}")),
                    );
                    return ModelHarvestOutcome::VendorError;
                }
            },
        };
        let client = JsonRpcClient::new(transport);
        // Nothing but the replies matters here: no thread is started, so nothing is asked of us.
        client.start(ClientHandlers {
            on_notification: Box::new(|_, _| {}),
            on_server_request: Box::new(|_, _, _| {}),
        });
        let asked = tokio::time::timeout(MODEL_HARVEST_TIMEOUT, async {
            client
                .request(
                    "initialize",
                    json!({
                        "clientInfo": { "name": "cadre", "title": null, "version": "0.0.0" },
                        "capabilities": null,
                    }),
                )
                .await
                .map_err(|e| format!("codex did not complete its handshake: {e}"))?;
            client.notify("initialized", Value::Null);
            harvest_codex_models(&client).await
        })
        .await;
        client.close();
        match asked {
            Ok(Ok(models)) if models.is_empty() => {
                catalog.record_outcome(
                    Vendor::Codex,
                    ModelHarvestOutcome::Empty,
                    Some("codex's model/list named no models".to_string()),
                );
                ModelHarvestOutcome::Empty
            }
            Ok(Ok(models)) => {
                catalog.record(Vendor::Codex, &executable, stamp, models);
                ModelHarvestOutcome::Ok
            }
            Ok(Err(reason)) => {
                catalog.record_outcome(
                    Vendor::Codex,
                    ModelHarvestOutcome::VendorError,
                    Some(reason),
                );
                ModelHarvestOutcome::VendorError
            }
            Err(_) => {
                catalog.record_outcome(
                    Vendor::Codex,
                    ModelHarvestOutcome::TimedOut,
                    Some(format!(
                        "codex did not answer model/list within {}s",
                        MODEL_HARVEST_TIMEOUT.as_secs()
                    )),
                );
                ModelHarvestOutcome::TimedOut
            }
        }
    }

    async fn start(
        &self,
        opts: SpawnOptions,
    ) -> Result<(Box<dyn AgentSession>, Events), AdapterError> {
        // Before anything is spawned: a server set codex cannot express is a request that cannot be
        // honoured, and the caller should hear that without a process having been started for it.
        let mcp_config = mcp::thread_config(
            &opts.mcp_servers,
            &opts.auto_allowed_tools,
            opts.replaces_vendor_computer_use,
        )
        .map_err(|refused| AdapterError::BadRequest(refused.to_string()))?;
        let session_mcp: Arc<BTreeSet<String>> =
            Arc::new(opts.mcp_servers.keys().cloned().collect());

        let (transport, spawned_from): (Arc<dyn Transport>, Option<String>) = match &self.connect {
            Connect::Scripted(scripted) => (Arc::clone(scripted) as Arc<dyn Transport>, None),
            Connect::Spawn => {
                let (transport, command) = spawn_app_server(&opts)?;
                (transport, Some(command))
            }
        };
        let client = JsonRpcClient::new(transport);
        let (sink, events) = queue::channel();

        // The executable this session is driving, resolved once and used twice: as the version
        // probe's subject and as the model catalog's key. One binding of the two, so a machine
        // cannot report a version for one `codex` and file a model list under another.
        let executable = self.version_of.clone().or(spawned_from);
        // Before the handshake, so the first thing in a transcript is what the rest of it was
        // produced by. Never fatal: `report_version` has no failure path — an unreachable or
        // unreadable binary is a value in the event, and the session starts either way.
        if let Some(executable) = &executable {
            self.report_version(&sink, executable).await;
        }
        // A scripted transport has no path at all. `codex` is the name the resolver's own last
        // resort uses (`codex::executable`, step 3), so the fallback is a key the harvest could
        // legitimately have been filed under rather than an invented one.
        let model_key = executable.unwrap_or_else(|| "codex".to_string());

        let approvals: Arc<Mutex<HashMap<String, PendingApproval>>> =
            Arc::new(Mutex::new(HashMap::new()));
        // MCP tools a person allowed for the rest of this session -- see `McpToolApproval`.
        let mcp_session_allows: Arc<Mutex<std::collections::HashSet<(String, String)>>> =
            Arc::default();
        let request_allows = Arc::clone(&mcp_session_allows);
        let request_client = Arc::downgrade(&client);
        // The calls the daemon says only read (`SpawnOptions::auto_allowed_tools`): answered here,
        // unasked, since `mcp::thread_config` made every tool of their server prompt.
        let auto_allowed = opts.auto_allowed_tools.clone();

        let notification_sink = sink.clone();
        let request_sink = sink.clone();
        /*
          **The stream ends with the transport, not with the session.** The session keeps `sink` to
          push through, so without this the stream stayed open for as long as the session lived -
          and the daemon holds a session until its stream ends. Shutdown with a live Codex chat
          hung for ever, and a Codex that died on its own left the chat reading `running`. The
          handlers are dropped when the client's read loop ends, which is when the host has gone.
        */
        let stream_guard = sink.close_on_drop();
        let pending = Arc::clone(&approvals);
        let child_approvals = Arc::clone(&approvals);
        let withdrawn: Arc<Mutex<std::collections::HashSet<String>>> = Arc::default();
        let child_withdrawn = Arc::clone(&withdrawn);
        let roster: Arc<Mutex<mcp::McpRoster>> = Arc::default();
        // The session's own handle on the roster the notification handler is about to take: an
        // asked-for refresh folds into the same one rather than into a second copy.
        let session_roster = Arc::clone(&roster);
        // `Weak`, not `Arc`: these handlers are owned by the client, so a strong handle here would
        // be a cycle that kept the client and its transport alive after the session dropped them.
        let roster_client = Arc::downgrade(&client);
        let roster_names = Arc::clone(&session_mcp);
        let roster_thread: Arc<Mutex<Option<String>>> = Arc::default();
        let thread_for_roster = Arc::clone(&roster_thread);
        let thread_for_requests = Arc::clone(&roster_thread);
        let subagents: Arc<Mutex<super::subagents::CodexSubagents>> = Arc::default();
        let notified_subagents = Arc::clone(&subagents);
        let (turns, _) = tokio::sync::watch::channel(TurnState::default());
        let notified_turns = turns.clone();
        let pending_compaction = Arc::new(Mutex::new(CompactionState::Idle));
        let notified_compaction = Arc::clone(&pending_compaction);
        let finished_turns: Arc<Mutex<std::collections::HashSet<String>>> = Arc::default();
        let notified_finished = Arc::clone(&finished_turns);
        client.start(ClientHandlers {
            on_notification: Box::new(move |method, params| {
                // Owned by this handler, so dropped with it. See `stream_guard` above.
                let _ = &stream_guard;
                // **Every notification is routed by thread, not only the turn boundaries** (#1033).
                // The app-server streams each sub-agent's own `turn/*`, `item/*` and MCP startup on
                // this same connection, keyed by the child's `threadId`. Checking only
                // `turn/started` and `turn/completed` kept a child's turn from settling ours but let
                // its commands and messages through as if this session had run them, and its MCP
                // servers overwrite our roster. A notification for another thread is that
                // thread's, tagged, and never reaches the roster or the turn tracking below.
                //
                // Before our own id is known nothing can be foreign: a child is spawned by a turn,
                // no turn starts before `thread/start` has answered, and a resume seeds the id
                // before it asks.
                if let Some(thread) = notification_thread(method, params) {
                    let own = thread_for_roster
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    if let Some(own) = own.as_deref().filter(|own| *own != thread) {
                        for event in normalize_child_notification(method, params, thread) {
                            notification_sink.push(event);
                        }
                        let mut tracker = notified_subagents
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let mut snapshots = tracker.on_child(method, params, thread, own);
                        // A child's own spawn — a grandchild — carries the grandchild's brief
                        // and spawning call, exactly as ours carries our children's.
                        if matches!(method, "item/started" | "item/completed") {
                            if let Some(item) = params.get("item") {
                                snapshots.extend(tracker.on_parent_item(item));
                            }
                        }
                        drop(tracker);
                        for event in snapshots {
                            notification_sink.push(event);
                        }
                        // **A child whose turn ended can no longer be answered.** Its approvals
                        // would otherwise stay on screen as cards nobody's answer can reach, and
                        // keep the session blocked; they are withdrawn, tagged, which retires
                        // each question without settling the parent's own turn.
                        if matches!(method, "turn/completed" | "thread/closed") {
                            let withdrawn: Vec<String> = {
                                let mut open = child_approvals
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                let ids: Vec<String> = open
                                    .iter()
                                    .filter(|(_, a)| a.params["threadId"].as_str() == Some(thread))
                                    .map(|(id, _)| id.clone())
                                    .collect();
                                let mut gone = child_withdrawn
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                for id in &ids {
                                    open.remove(id);
                                    gone.insert(id.clone());
                                }
                                ids
                            };
                            for request_id in withdrawn {
                                notification_sink.push(cadre_adapter::types::NormalizedEvent::new(
                                    EventKind::PermissionWithdrawn,
                                    json!({
                                        "requestId": request_id,
                                        "cause": "cancelled",
                                        "reason": "the subagent that asked is no longer working",
                                        SUBAGENT_ID_KEY: thread,
                                    }),
                                ));
                            }
                        }
                        return;
                    }
                }
                if method == MCP_STARTUP_STATUS {
                    on_mcp_startup(
                        params,
                        &roster,
                        &roster_names,
                        &notification_sink,
                        &roster_client,
                        &thread_for_roster,
                    );
                    return;
                }
                let turn = params["threadId"]
                    .as_str()
                    .zip(params["turn"]["id"].as_str());
                if matches!(method, "turn/started" | "turn/completed") {
                    if let Some((thread, id)) = turn {
                        // Drop an already-completed start before either tracker, so it
                        // cannot overwrite a newer active turn or emit a phantom start.
                        if method == "turn/started" && notified_finished.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(id) { return; }
                        {
                            let mut compact = notified_compaction.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            if method == "turn/started" && matches!(*compact, CompactionState::AwaitingTurn)
                            {
                                *compact = CompactionState::Running(id.to_string());
                            } else if method == "turn/completed" && matches!(&*compact, CompactionState::Running(active) if active == id) {
                                *compact = CompactionState::Idle;
                            }
                        }
                        if method == "turn/completed" {
                            notified_finished
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .insert(id.to_string());
                        }
                        let target = (thread.to_string(), id.to_string());
                        notified_turns.send_modify(|state| {
                            let mut emit = method == "turn/started"
                                || state.active.as_ref().is_none_or(|active| active == &target);
                            if method == "turn/started" {
                                state.active = Some(target);
                            } else {
                                state.completed = Some(target.clone());
                                if emit {
                                    state.active = None;
                                }
                                if let Some(pending) = &mut state.interruption {
                                    if pending.target == target {
                                        pending.terminal = Some(params.clone());
                                        // The daemon settles a requested Stop after interrupt()
                                        // returns. Do not also queue a terminal event which might
                                        // be consumed after the next user message (#646).
                                        emit = false;
                                    }
                                }
                            }
                            // Queue the event before waking Stop, so its final settlement cannot
                            // overtake this notification and accidentally settle a following turn.
                            if emit {
                                for event in normalize_app_server_notification(method, params) {
                                    notification_sink.push(event);
                                }
                            }
                        });
                        return;
                    }
                }
                for event in normalize_app_server_notification(method, params) {
                    notification_sink.push(event);
                }
                // Our own `collabAgentToolCall`: the brief, the spawning call and our view of each
                // child's status, joined onto the child's snapshot. After the tool row, so a reader
                // meets the call before the agent it started.
                if matches!(method, "item/started" | "item/completed") {
                    if let Some(item) = params.get("item") {
                        let snapshots = notified_subagents
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .on_parent_item(item);
                        for event in snapshots {
                            notification_sink.push(event);
                        }
                    }
                }
            }),
            on_server_request: Box::new(move |id, method, params| {
                let mcp_tool = McpToolApproval::of(method, params);
                if !is_approval_method(method) && mcp_tool.is_none() {
                    // A server request CADRE does not serve. Left unanswered deliberately: the
                    // vendor's own timeout is the honest outcome for a question we cannot route,
                    // and inventing a refusal would deny a capability we simply have not modelled.
                    return;
                }
                // Answered here, unasked: a call that only reads, or a tool the person already
                // allowed for this session -- Codex has no standing allow for an MCP tool of its
                // own to send instead.
                if let Some(tool) = &mcp_tool {
                    let reads = tool.tool.as_deref().is_some_and(|name| {
                        auto_allowed
                            .get(&tool.server)
                            .is_some_and(|allow| allow.allows(name, &tool.input))
                    });
                    let allowed = reads
                        || tool.key().is_some_and(|key| {
                            request_allows
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .contains(&key)
                        });
                    if allowed {
                        if let Some(client) = request_client.upgrade() {
                            client.respond(id, McpToolApproval::reply(true));
                        }
                        return;
                    }
                }
                if method == PERMISSIONS_APPROVAL && requested_profile(params).is_none() {
                    // A sandbox escalation whose reply CADRE could only get wrong. `permissions` is
                    // required in the params and is the only thing an allow can grant; without it
                    // the sole schema-valid reply grants nothing, which is a denial this method
                    // cannot express. Raising a prompt would show a human a question no answer of
                    // theirs can resolve, so this says so once and lets the vendor's own timeout be
                    // the outcome — the same policy as the requests above.
                    request_sink.emit(
                        EventKind::Error,
                        json!({ "message": format!(
                            "codex asked to widen its sandbox but named no permissions, so CADRE \
                             has no reply that would mean allowing it — answer this one in the \
                             Codex TUI ({method})"
                        ) }),
                    );
                    return;
                }
                let request_id = id_key(id);
                pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(
                        request_id.clone(),
                        PendingApproval {
                            id: id.clone(),
                            method: method.to_string(),
                            params: params.clone(),
                        },
                    );
                // An MCP tool is asked about as the tool it is -- `mcp__<server>__<tool>` with the
                // call's arguments, the name its call row in the chat carries -- not as the
                // elicitation that carried the question.
                let mut data = match &mcp_tool {
                    Some(tool) => {
                        json!({ "requestId": request_id, "tool": tool.name(), "input": tool.shown_input() })
                    }
                    None => json!({ "requestId": request_id, "tool": method, "input": params }),
                };
                // A sub-agent's approval arrives on this connection too, and a person must still
                // answer it here: it is raised like any other, and names the child so that the
                // lifecycle knows whose question it is (`cadre_protocol::lifecycle`) and a panel
                // can say which agent asked. The client never hides an approval for being tagged.
                if let Some(thread) = params.get("threadId").and_then(Value::as_str) {
                    let foreign = thread_for_requests
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .as_deref()
                        .is_some_and(|own| own != thread);
                    if foreign {
                        data[SUBAGENT_ID_KEY] = json!(thread);
                    }
                }
                request_sink.emit(EventKind::PermissionRequest, data);
            }),
        });

        let session = CodexAppServerSession {
            client: Arc::clone(&client),
            approvals,
            mcp_session_allows,
            turns,
            turn_operation: tokio::sync::Mutex::new(()),
            thread_id: roster_thread,
            subagents,
            withdrawn,
            mcp_config,
            roster: session_roster,
            session_mcp,
            sink,
            effort: Mutex::new(opts.arg_str("reasoningEffort").map(|effort| json!(effort))),
            policy: Mutex::default(),
            cwd: opts.cwd.clone(),
            started_turn: Mutex::default(),
            finished_turns,
            pending_compaction,
        };
        /*
          **A failed or hung handshake closes the server it started.** The process and its read pump
          already exist here, and the pump holds the client -- so returning the error without
          closing left a live `codex app-server` that nothing could reach or stop, one per failed
          start. And `initialize` / `thread/start` have no deadline of their own, so a server that
          never answered them held the caller forever. Both were found by an independent review of
          prompt enhancement (#1001), which starts sessions it cannot afford to leak; the probe and
          every spawn share the fix.

          The deadline is **the caller's to ask for** (`startupTimeoutMs`), not imposed on every
          spawn: an ordinary session that took longer than a fixed budget to start used to work,
          and still does. A one-shot internal run that cannot afford to wait for ever sets it.
        */
        let deadline = opts
            .args
            .get("startupTimeoutMs")
            .and_then(Value::as_u64)
            .map(std::time::Duration::from_millis);
        let init = match deadline {
            Some(limit) => tokio::time::timeout(limit, session.init(&opts))
                .await
                .unwrap_or_else(|_| {
                    Err(AdapterError::Other(format!(
                        "the codex app-server did not finish starting within {}ms",
                        limit.as_millis()
                    )))
                }),
            None => session.init(&opts).await,
        };
        if let Err(err) = init {
            session.client.close();
            return Err(err);
        }

        // The model harvest, in a **detached** task and never awaited: a `model/list` is one round
        // trip on a connection that is already open, but it is still a round trip, and nothing about
        // starting this session needs its answer. §5.1's rule — no probe on a critical path — is
        // about processes; the same reasoning covers a request that would delay a spawn for
        // information the spawn does not use.
        //
        // After `init`, not before, so the harvest cannot delay the handshake the session does need,
        // and so a session that failed to start files nothing.
        {
            let catalog = self.catalog();
            let client = Arc::clone(&client);
            let executable = model_key.clone();
            // Taken before the await, for the reason the claude adapter gives: the answer must be
            // filed against the binary this session started.
            let stamp = catalog.stamp_of(&executable);
            tokio::spawn(async move {
                // **Bounded**, and the bound is not optional. `JsonRpcClient::request` settles only
                // when the server answers or the transport closes, so an app-server that accepts
                // `model/list` and never replies would keep this task -- and the `Arc` it holds on
                // the client and its transport -- alive for as long as the child stayed up, long
                // after the session it belongs to was dropped. `MODEL_LIST_PAGES` bounds the number
                // of pages, not the wait for one. (Raised by an independent review.)
                //
                // **`unwrap_or_default` used to eat the timeout here**, turning it into an empty
                // `Vec` that `record` then dropped on the floor — two swallows in one line, and the
                // result was a client told "nothing harvested yet" about a codex that had been
                // asked and had not answered. The three arms below are the same control flow with
                // its outcome named. Nothing waits on any of them.
                match tokio::time::timeout(MODEL_HARVEST_TIMEOUT, harvest_codex_models(&client))
                    .await
                {
                    Ok(Ok(models)) => catalog.record(Vendor::Codex, &executable, stamp, models),
                    Ok(Err(reason)) => catalog.record_outcome(
                        Vendor::Codex,
                        cadre_protocol::generated::ModelHarvestOutcome::VendorError,
                        Some(reason),
                    ),
                    Err(_) => catalog.record_outcome(
                        Vendor::Codex,
                        cadre_protocol::generated::ModelHarvestOutcome::TimedOut,
                        Some(format!(
                            "codex did not answer model/list within {}s",
                            MODEL_HARVEST_TIMEOUT.as_secs()
                        )),
                    ),
                }
            });
        }

        Ok((Box::new(session), events))
    }
}

/// How many `model/list` pages one harvest will follow.
///
/// The vendor's `limit` "defaults to a reasonable server-side value" and the reply carries a
/// `nextCursor`, so a single page is not guaranteed to be the whole list. A bound rather than a
/// `while` loop because this runs unattended against a vendor reply: a server that returned a
/// cursor pointing at itself would otherwise spin forever in a detached task nobody is watching.
/// Four pages is far more than either recorded list needs and small enough that the cap is never
/// the interesting failure.
const MODEL_LIST_PAGES: usize = 4;

/// How long the whole `model/list` harvest may take.
///
/// The same budget the claude side uses, and for the same asymmetry: a slow answer costs nothing
/// (the task is detached and nothing waits on it) while an answer that never comes must not keep a
/// task and a transport handle alive for the life of the child.
const MODEL_HARVEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Ask `model/list`, following `nextCursor` up to [`MODEL_LIST_PAGES`] times.
///
/// **Every failure loses the list and keeps its reason, and a *partial* answer is a failure.** A
/// build that does not know the method answers a JSON-RPC error, and a session must not be worse
/// off for having asked: the caller files the reason as an outcome and leaves whatever list a
/// previous session recorded standing, so an older codex advertises no *new* models rather than
/// emptying a list a newer one had filed.
///
/// Counting a half-read pagination as a *success* would defeat exactly that rule -- page one
/// succeeding and page two failing would replace a complete list with a shorter one that looks
/// complete. So the pages are accumulated and discarded unless the sequence finished, which means
/// either a `nextCursor` that ran out or a page that returned none. (Raised by an independent
/// review.)
///
/// Running out of [`MODEL_LIST_PAGES`] is likewise not a completion: it means the vendor has more to
/// say than this function will read, and a truncated menu presented as the whole one is the same
/// defect a page failure would be.
///
/// **`Err` rather than an empty `Vec`, which is the change.** Discarding the pages was always
/// right; discarding *why* was not — `let Ok(answer) = … else { break }` threw the RPC error away,
/// and every one of these three failures then arrived at the catalog as an indistinguishable empty
/// list. The `String` is for a person; the caller decides what outcome it maps to.
async fn harvest_codex_models(
    client: &JsonRpcClient,
) -> Result<Vec<cadre_protocol::generated::MachineModel>, String> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    let mut complete = false;
    for _ in 0..MODEL_LIST_PAGES {
        let params = match &cursor {
            Some(cursor) => json!({ "cursor": cursor }),
            // Every member of `ModelListParams` is optional at the recorded build, so an empty
            // object is a complete request. Sent as `{}` rather than `null` because the object is
            // what the schema describes, and `includeHidden` is deliberately left at its default:
            // the vendor's own word for those is "hidden from the default picker list", and this
            // list is a picker.
            None => json!({}),
        };
        // The error is *carried out*, not swallowed. A build that does not know `model/list`
        // answers a JSON-RPC error, and that answer is the most useful thing anyone asking "why is
        // my codex model list empty?" could be told.
        let answer = client
            .request("model/list", params)
            .await
            .map_err(|e| format!("codex answered model/list with an error: {e}"))?;
        out.extend(cadre_adapter::models::codex_models_from_list(&answer));
        // **The cap is on the aggregate, not on the page.** `codex_models_from_list` allows
        // `MAX_MODELS_PER_VENDOR` per call, so four pages of it would be four times the bound this
        // list is copied onto every `daemon.info` and every `uplink.hello` under. Truncating here is
        // a completion rather than a failure: what was read is the head of the vendor's own order,
        // which is the part a picker wants. (Raised by an independent review.)
        if out.len() >= cadre_adapter::models::MAX_MODELS_PER_VENDOR {
            out.truncate(cadre_adapter::models::MAX_MODELS_PER_VENDOR);
            complete = true;
            break;
        }
        match answer
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            Some(next) => cursor = Some(next.to_string()),
            None => {
                complete = true;
                break;
            }
        }
    }
    if complete {
        Ok(out)
    } else {
        Err(format!(
            "codex's model/list still had more pages after {MODEL_LIST_PAGES}; a truncated menu \
             presented as the whole one is worse than none"
        ))
    }
}

/// `item/permissions/requestApproval` — the one approval whose reply is a permission *grant*
/// rather than a verdict, and therefore the one that cannot be built from the decision alone.
const PERMISSIONS_APPROVAL: &str = "item/permissions/requestApproval";

/// How Codex asks to run an MCP tool whose `approval_mode` is `prompt` -- see
/// [`mcp::thread_config`], which sets that for every tool of the computer-use server that is not
/// read-only. The same method carries an MCP server's own form questions, which are not approvals
/// and stay unanswered, as every request CADRE does not model does.
const MCP_ELICITATION: &str = "mcpServer/elicitation/request";

/// One `mcpServer/elicitation/request` that is Codex asking to run an MCP tool.
///
/// Measured on codex-cli 0.163.0: `params` carry `serverName`, `_meta.codex_approval_kind:
/// "mcp_tool_call"`, the arguments as `_meta.tool_params`, and the tool's name **only** inside
/// `message` (`Allow the cua MCP server to run tool "move_cursor"?`). The reply is MCP's
/// `ElicitResult`, `{"action": "accept" | "decline", "content": {}}`.
#[derive(Debug, Clone, PartialEq)]
struct McpToolApproval {
    server: String,
    /// `None` when the message did not name it in the measured shape.
    tool: Option<String>,
    input: Value,
    message: String,
}

impl McpToolApproval {
    fn of(method: &str, params: &Value) -> Option<Self> {
        if method != MCP_ELICITATION
            || params["_meta"]["codex_approval_kind"].as_str() != Some("mcp_tool_call")
        {
            return None;
        }
        let server = params["serverName"].as_str()?.to_string();
        let message = params["message"].as_str().unwrap_or_default().to_string();
        let tool = message
            .split_once("run tool \"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(tool, _)| tool.to_string())
            .filter(|tool| !tool.is_empty());
        // As sent, missing included: `AutoAllow::allows` reads anything but an object as "cannot
        // tell", so a call whose arguments did not arrive is asked about rather than let through.
        let input = params["_meta"]["tool_params"].clone();
        Some(Self {
            server,
            tool,
            input,
            message,
        })
    }

    /// The name the call carries everywhere else in CADRE; the server's alone when the tool is
    /// unnamed, which is still asked about rather than left to hang.
    fn name(&self) -> String {
        match &self.tool {
            Some(tool) => format!("mcp__{}__{tool}", self.server),
            None => format!("mcp__{}", self.server),
        }
    }

    /// What the prompt shows. An unnamed tool is shown with Codex's own question, so the person is
    /// not asked to approve an operation nobody named.
    fn shown_input(&self) -> Value {
        match &self.tool {
            Some(_) if self.input.is_null() => json!({}),
            Some(_) => self.input.clone(),
            None => json!({ "message": self.message, "arguments": self.input }),
        }
    }

    /// What a session-wide allow is remembered by: the **whole tool**, not one input. An MCP tool
    /// has no command prefix or path to narrow a rule by -- unlike the `Bash` rules
    /// `AgentSession::session_scoped_approvals` warns about -- and Claude's own "always allow" for
    /// an MCP tool is the same per-tool rule. A pair, not a joined name, so `docs` + `x__erase`
    /// cannot be mistaken for `docs__x` + `erase`; and `None` for an unnamed tool, which is never
    /// remembered, since two unnamed calls need not be the same operation.
    fn key(&self) -> Option<(String, String)> {
        self.tool
            .as_ref()
            .map(|tool| (self.server.clone(), tool.clone()))
    }

    fn reply(allow: bool) -> Value {
        if allow {
            json!({ "action": "accept", "content": {} })
        } else {
            json!({ "action": "decline" })
        }
    }
}

/// One approval the vendor is blocked on, kept until it is answered.
#[derive(Debug, Clone)]
struct PendingApproval {
    /// The raw JSON-RPC id to answer.
    id: Value,
    /// The method that asked. Kept because it decides which reply dialect to use.
    method: String,
    /// The request's own params. Kept because `PermissionsRequestApprovalResponse` requires a
    /// `permissions` profile, and the only profile CADRE can honestly grant is the one that was
    /// asked for — `allow` is a bare boolean and says nothing about *which* permissions. Forwarding
    /// them to clients as the event's `input` is not enough: the decision arrives later, from
    /// another machine, with nothing but a `requestId`.
    params: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TurnState {
    active: Option<(String, String)>,
    completed: Option<(String, String)>,
    interruption: Option<PendingInterrupt>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingInterrupt {
    target: (String, String),
    terminal: Option<Value>,
}

// Restore a withheld terminal if Stop exits without settling it (RPC error/timeout/abort).
struct InterruptGuard<'a> {
    turns: &'a tokio::sync::watch::Sender<TurnState>,
    sink: &'a cadre_adapter::queue::EventSink,
    committed: bool,
}
impl Drop for InterruptGuard<'_> {
    fn drop(&mut self) {
        self.turns.send_modify(|state| {
            let Some(pending) = state.interruption.take() else {
                return;
            };
            if !self.committed
                && state.active.is_none()
                && state.completed.as_ref() == Some(&pending.target)
            {
                if let Some(params) = pending.terminal {
                    for event in normalize_app_server_notification("turn/completed", &params) {
                        self.sink.push(event);
                    }
                }
            }
        });
    }
}

#[derive(Debug)]
pub struct CodexAppServerSession {
    client: Arc<JsonRpcClient>,
    turns: tokio::sync::watch::Sender<TurnState>,
    // Stop must not observe idle while a concurrent turn/start is still awaiting its response.
    turn_operation: tokio::sync::Mutex<()>,
    /// `request_id` -> the approval waiting on it.
    approvals: Arc<Mutex<HashMap<String, PendingApproval>>>,
    /// The MCP tools (`McpToolApproval::key`) a person allowed for the rest of this session.
    mcp_session_allows: Arc<Mutex<std::collections::HashSet<(String, String)>>>,
    /// Shared with the notification handler, which needs it to ask `mcpServerStatus/list` about
    /// *this* thread — without `threadId` the list answers from the global config alone, and the
    /// servers `thread/start` added for this session are not in it.
    thread_id: Arc<Mutex<Option<String>>>,
    /// Every child thread, shared with the notification handler that folds them. See
    /// [`super::subagents`]; the session reads it for a per-agent Stop.
    subagents: Arc<Mutex<super::subagents::CodexSubagents>>,
    /// Approvals withdrawn because the subagent that asked stopped, so a late answer to one is
    /// recognised as moot. Grows by one per such withdrawal, which is rare and ends with the session.
    withdrawn: Arc<Mutex<std::collections::HashSet<String>>>,
    /// The `config` override `thread/start` carries — see [`mcp::thread_config`]. `None` sends the
    /// byte-identical request that shipped before.
    mcp_config: Option<Value>,
    /// Shared with the notification handler, so an asked-for refresh folds its answer into the same
    /// roster the notifications fold into. Two rosters would be two answers to one question.
    roster: Arc<Mutex<mcp::McpRoster>>,
    /// The names CADRE itself passed for this session, which is what stamps each row's `origin`.
    session_mcp: Arc<BTreeSet<String>>,
    sink: cadre_adapter::queue::EventSink,
    /// `turn/start`'s `effort`, from the internal `reasoningEffort` arg or a later
    /// [`AgentSession::set_effort`]. `None` — a session nobody chose a level for — sends the
    /// byte-identical request that shipped before, so the thread uses the user's own
    /// `model_reasoning_effort`. Prompt enhancement (#1001) sets it, because a one-shot rewrite must
    /// not inherit a `high` effort someone configured for real work.
    effort: Mutex<Option<Value>>,
    /// No-approval mode as Codex runs it (#1417): what CADRE wants and what the thread was last
    /// given. Read and changed under `turn_operation`, so a switch and a `turn/start` never cross.
    policy: Mutex<super::policy::ThreadPolicy>,
    /// The working directory, for `config/read`: trust is per project.
    cwd: String,
    /// The turn `send` last started, for leaving no-approval mode, which `TurnState::active` alone
    /// cannot answer: a late `turn/completed` from an earlier turn makes `send` leave `active` to a
    /// `turn/started` that may not have arrived yet, and a `send` dropped after writing its
    /// `turn/start` never reads the answer at all. See [`StartedTurn`]. (Raised by an independent
    /// review, twice.)
    started_turn: Mutex<Option<StartedTurn>>,
    /// Ids of this thread's turns that completed since the last `turn/start` was written. Shared
    /// with the notification handler; emptied as each `turn/start` goes out.
    finished_turns: Arc<Mutex<std::collections::HashSet<String>>>,
    pending_compaction: Arc<Mutex<CompactionState>>,
}

/// Whether a refused `turn/steer` means "there was no turn to steer" rather than a fault.
///
/// `no active turn to steer` is the sentence codex-cli 0.163 answers with (measured: JSON-RPC
/// `-32600`); a stale `expectedTurnId` is the same fact about a turn that ended and another began.
fn is_no_turn_refusal(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("no active turn")
        || lower.contains("expectedturnid")
        || lower.contains("expected turn")
}

/// Only the compacting turn's terminal notification releases a reservation. The
/// uncorrelated thread/compacted and error notifications can trail an earlier attempt.
#[derive(Debug, Default)]
enum CompactionState {
    #[default]
    Idle,
    AwaitingTurn,
    Running(String),
}

/// A turn `send` started and may still be running.
#[derive(Clone, Debug, PartialEq, Eq)]
enum StartedTurn {
    /// `turn/start` was written and its answer not read: it may be starting or running.
    Pending,
    /// The answer named it, and it had not ended yet.
    Turn(String),
}

/// The notification codex sends as each MCP server moves through startup.
const MCP_STARTUP_STATUS: &str = "mcpServer/startupStatus/updated";

/// How many passes [`CodexAppServerSession::unload_subagents`] makes before giving up on a Codex
/// that keeps spawning while it unloads.
const UNLOAD_SWEEPS: usize = 4;

/// How long `config/read` may take before "Ask me" falls back to the read-only sandbox.
const CONFIG_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a per-agent or session-level subagent Stop waits for the app-server's answer.
const SUBAGENT_STOP_BOUND: std::time::Duration = std::time::Duration::from_secs(10);

/// How long one `mcpServerStatus/list` may take. Detached and bounded, as the model harvest is: a
/// slow answer costs nothing and an answer that never comes must not pin the client.
const MCP_LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// How many 50ms polls [`on_mcp_startup`]'s list task spends waiting for the thread id — two
/// seconds, far longer than a `thread/start` answer takes and far shorter than a server startup.
const MCP_LIST_THREAD_ID_POLLS: usize = 40;

/// One `mcpServer/startupStatus/updated`, folded into the roster and republished.
///
/// The whole roster goes out after every change, because the event is a replacement. When the
/// change is a server coming up, `mcpServerStatus/list` is asked — detached, bounded — for the tool
/// count the notification does not carry, and the roster goes out again if that changed anything.
/// The list is asked per *transition to connected* rather than per notification, so a session with
/// five servers costs five list calls, not fifteen.
fn on_mcp_startup(
    params: &Value,
    roster: &Arc<Mutex<mcp::McpRoster>>,
    session_mcp: &Arc<BTreeSet<String>>,
    sink: &cadre_adapter::queue::EventSink,
    client: &Weak<JsonRpcClient>,
    thread_id: &Arc<Mutex<Option<String>>>,
) {
    let (changed, snapshot, connected) = {
        let mut roster = roster
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = roster.apply_startup(params);
        let connected = params
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| changed && roster.is_connected(name));
        (changed, roster.snapshot(session_mcp), connected)
    };
    if !changed {
        return;
    }
    sink.emit(EventKind::McpStatus, snapshot);
    if !connected {
        return;
    }
    let Some(client) = client.upgrade() else {
        return;
    };
    let roster = Arc::clone(roster);
    let session_mcp = Arc::clone(session_mcp);
    let sink = sink.clone();
    let thread_id = Arc::clone(thread_id);
    tokio::spawn(async move {
        // The error is dropped on purpose here: a failed list loses a tool count and nothing else,
        // because the roster already said the server is connected, which is the fact that matters.
        // The *asked-for* refresh keeps it — see [`CodexAppServerSession::refresh_mcp`].
        let _ = harvest_roster(
            &client,
            &roster,
            &session_mcp,
            &sink,
            &thread_id,
            Harvest::Startup,
        )
        .await;
    });
}

/// Which caller a [`harvest_roster`] is serving. The two differ in what they are willing to wait
/// for and in what silence means to them, and both differences are decisions rather than defaults.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Harvest {
    /// A server just came up. The thread id may not exist yet, and an unchanged roster is a
    /// non-event nobody is waiting on.
    Startup,
    /// Somebody asked. The thread has long since started, and an unchanged roster is the *answer* —
    /// a person who pressed refresh and saw nothing has been told nothing.
    Refresh,
}

/// Ask `mcpServerStatus/list` for what the notification does not carry, and republish the roster.
///
/// Shared by the startup handler and by an explicit refresh, deliberately: two paths to the same
/// answer would be two chances to disagree about what a roster is, and the second one would be the
/// one nobody notices is wrong.
///
/// # Two harvests in flight are not ordered, and that is tolerated rather than overlooked
///
/// The lock is taken to apply an answer and dropped before the next request, so two harvests whose
/// answers cross publish in the order the answers arrive rather than the order they were asked.
/// This is not new — the startup handler already spawns one of these per server reaching
/// `connected`, so a session with five servers has always had five in flight — and a refresh only
/// adds one more participant.
///
/// It is left alone because of what can actually be stale: [`mcp::McpRoster::apply_list`] reads
/// **tool counts** and adds servers that advertise tools; every status in the roster comes from the
/// notifications, which are ordered by the transport. So the worst outcome is a tool count from the
/// older of two answers taken seconds apart, on a roster that the next notification or refresh
/// corrects. Serialising these would mean holding a lock across a vendor round trip, or a
/// generation counter on a value nobody makes a decision from — a real cost against a stale integer.
async fn harvest_roster(
    client: &JsonRpcClient,
    roster: &Arc<Mutex<mcp::McpRoster>>,
    session_mcp: &BTreeSet<String>,
    sink: &cadre_adapter::queue::EventSink,
    thread_id: &Arc<Mutex<Option<String>>>,
    caller: Harvest,
) -> Result<(), String> {
    // **Wait for the thread id, bounded.** A fast server reports `ready` while `thread/start` is
    // still being answered, and a list asked without `threadId` answers from the global config —
    // the servers this session added are not in it (measured). So the id is polled for rather than
    // read once; a `None` after the bound means the thread never started, and the global list is
    // the honest fallback. A refresh reads it once: by the time anyone can press a button the
    // thread has started, and sleeping two seconds to discover otherwise helps nobody.
    let polls = match caller {
        Harvest::Startup => MCP_LIST_THREAD_ID_POLLS,
        Harvest::Refresh => 1,
    };
    let mut id = None;
    for poll in 0..polls {
        id = thread_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if id.is_some() {
            break;
        }
        if poll + 1 < polls {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
    let mut params = json!({ "detail": "toolsAndAuthOnly" });
    if let Some(thread_id) = id {
        params["threadId"] = json!(thread_id);
    }
    let answer = match tokio::time::timeout(
        MCP_LIST_TIMEOUT,
        client.request("mcpServerStatus/list", params),
    )
    .await
    {
        Ok(Ok(answer)) => answer,
        // An older build without the method answers an error, and a build that never answers hits
        // the bound. Both are reported as text to whoever asked, and both are ignored by startup.
        Ok(Err(error)) => return Err(error),
        Err(_) => return Err("codex did not answer mcpServerStatus/list in time".to_string()),
    };
    let publish = {
        let mut roster = roster
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = roster.apply_list(&answer);
        // The snapshot is taken under the lock that applied the answer, so a refresh publishes the
        // roster this answer produced rather than one a concurrent notification wrote afterwards.
        (changed || caller == Harvest::Refresh).then(|| roster.snapshot(session_mcp))
    };
    if let Some(snapshot) = publish {
        sink.emit(EventKind::McpStatus, snapshot);
    }
    Ok(())
}

impl CodexAppServerSession {
    /// The handshake, verified against `codex-cli 0.133`: `initialize` -> `initialized`
    /// notification -> `thread/start` (fresh) or `thread/resume` when `args.resumeThreadId` is set.
    async fn init(&self, opts: &SpawnOptions) -> Result<(), AdapterError> {
        self.client
            .request(
                "initialize",
                json!({
                    "clientInfo": { "name": "cadre", "title": null, "version": "0.0.0" },
                    "capabilities": null,
                }),
            )
            .await
            .map_err(AdapterError::Other)?;
        self.client.notify("initialized", Value::Null);

        /*
          **Plugin skills, as an extra skill root, before the thread exists** -- the thread reads its
          skills when it starts. `skills/` under the directory the daemon wrote (`SpawnOptions::
          skills_dir`), whose every child is one skill. This server is the session's own, so the
          root reaches no other session.

          A refusal is not the session's failure: a `codex` without the method (before 0.16x) runs
          the chat as it always did, without the skills, and says why on stderr.
        */
        if let Some(dir) = &opts.skills_dir {
            let root = dir.join("skills").to_string_lossy().into_owned();
            if let Err(err) = self
                .client
                .request("skills/extraRoots/set", json!({ "extraRoots": [root] }))
                .await
            {
                eprintln!("[cadre] codex did not take the plugin skills for this session: {err}");
            }
        }

        let mut params = serde_json::Map::new();
        params.insert("cwd".into(), json!(opts.cwd));
        /*
          **No-approval mode is Codex's own (#1417):** `approvalPolicy: never` with the
          `danger-full-access` sandbox, so Codex raises no approval request at all — the equivalent
          of Claude's `bypassPermissions`. Before this, Codex ran `on-request` in every mode and
          CADRE's gate auto-approved each request, escalations included, so the sandbox already
          stopped nothing Codex asked to do; it only made each such command fail once first.

          **"Ask me" sends `on-request` with an explicit `workspace-write` sandbox (#1436)**, never
          the person's own `sandbox_mode`. Left to the configuration, a `danger-full-access` there
          gave Codex nothing to ask about, so "Ask me" never asked. Under `workspace-write`, a write
          outside the workspace, a network command or a `.git` write is asked about (measured on
          0.163.0); the person's `[sandbox_workspace_write]` table still applies. Sent on resume and
          fork too, where it also replaces a full-access override persisted into the thread. The
          answer says what Codex gave, and [`super::policy::ThreadPolicy`] keeps it for the way
          back out of no-approval mode. "Approve for me" is "Ask me" with a reviewer: same sandbox.
        */
        let (approval, sandbox) = if opts.bypass_approvals {
            (super::policy::NEVER, "danger-full-access")
        } else {
            (super::policy::ASK, super::policy::ASK_SANDBOX_MODE)
        };
        params.insert("approvalPolicy".into(), json!(approval));
        params.insert("sandbox".into(), json!(sandbox));
        /*
          "Approve for me" (owner, 2026-10-24): Codex's own reviewer decides each approval first.
          Sent as the user's reviewer on a resume or fork that is not in that mode, because the
          override is persisted with the thread and a chat resumed out of it must not keep a model
          answering for the person. A fresh start outside it sends nothing, as before.
        */
        let auto_review = opts.permission_mode.as_deref() == Some("auto");
        let fresh =
            opts.arg_str("resumeThreadId").is_none() && opts.arg_str("forkThreadId").is_none();
        let reviewer = if auto_review {
            Some(super::policy::AUTO_REVIEW)
        } else if fresh {
            None
        } else {
            Some(super::policy::USER_REVIEW)
        };
        if let Some(reviewer) = reviewer {
            params.insert("approvalsReviewer".into(), json!(reviewer));
        }
        // Provider probes bypass the session manager; saving their rollouts would cause mirror
        // discovery (and the vendor's own history UI) to display internal health checks as chats.
        if opts.args.get("persistSession") == Some(&json!(false)) {
            params.insert("ephemeral".into(), json!(true));
        }
        // Omitted entirely when the binding names no model, so a thread started without one is the
        // byte-identical request that shipped before.
        if let Some(model) = &opts.model {
            params.insert("model".into(), json!(model));
        }
        // Likewise omitted when the binding names no MCP server. Accepted by `thread/resume` as
        // well as `thread/start` (both carry `config` at the recorded build), so a resumed thread
        // gets the same servers it was started with.
        if let Some(config) = &self.mcp_config {
            params.insert("config".into(), config.clone());
        }

        let resume = opts.arg_str("resumeThreadId").map(str::to_string);
        // "Branch in new chat" (#1027): `thread/fork` copies the source thread into a new one,
        // through `lastTurnId` inclusive when it is named. Daemon-owned like `resumeThreadId`, and
        // the new thread's id comes back on `result.thread.id` exactly as a start's does — so the
        // fallback below is the resume's alone, never the source's id.
        let fork = opts.arg_str("forkThreadId").map(str::to_string);
        let method = match (&fork, &resume) {
            (Some(source), _) => {
                params.insert("threadId".into(), json!(source));
                if let Some(turn) = opts.arg_str("forkLastTurnId") {
                    params.insert("lastTurnId".into(), json!(turn));
                }
                "thread/fork"
            }
            (None, Some(thread_id)) => {
                params.insert("threadId".into(), json!(thread_id));
                "thread/resume"
            }
            (None, None) => "thread/start",
        };
        // A resumed thread's id is ours before the server says so, and the notification router
        // needs it from the first frame: a resumed parent's children may already be loaded, and a
        // child's frame read while our id was unknown would pass as ours (review finding, #1033).
        if let Some(thread_id) = &resume {
            *self
                .thread_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(thread_id.clone());
        }
        let answer = self
            .client
            .request(method, Value::Object(params))
            .await
            .map_err(AdapterError::Other)?;
        let id = answer
            .get("thread")
            .and_then(|t| t.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or(if fork.is_some() { None } else { resume });
        *self
            .thread_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = id;
        self.policy().record_thread(
            &answer,
            opts.bypass_approvals,
            approval,
            method == "thread/start",
        );
        // A fresh start that sent no reviewer got the user's, which is Codex's default.
        self.policy().record_reviewer(
            &answer,
            auto_review,
            Some(reviewer.unwrap_or(super::policy::USER_REVIEW)),
        );
        let mut metadata = serde_json::Map::new();
        metadata.insert("phase".into(), json!("session_metadata"));
        for (source, target) in [
            ("model", "model"),
            ("modelReasoningEffort", "reasoningEffort"),
        ] {
            if let Some(value) = answer
                .get(source)
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
            {
                metadata.insert(target.into(), json!(value));
            }
        }
        if metadata.len() > 1 {
            self.sink.push(cadre_adapter::types::NormalizedEvent::new(
                EventKind::Status,
                Value::Object(metadata),
            ));
        }
        Ok(())
    }
}

impl CodexAppServerSession {
    /// Refuse a switch that would loosen nothing but cannot reach a turn already running, then
    /// unload the subagents that would keep the old policy. Called under `turn_operation`.
    async fn refuse_while_working(&self, holding: &str, choose: &str) -> Result<(), AdapterError> {
        let running = self.has_running_turn();
        if running {
            return Err(AdapterError::Other(format!(
                "Codex is still replying with {holding}, and a running Codex turn cannot be \
                 changed. Wait for the reply to finish or press Stop, then choose {choose} again."
            )));
        }
        let working = self
            .subagents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .working()
            .len();
        if working > 0 {
            return Err(AdapterError::Other(format!(
                "{working} Codex subagent(s) are still working with {holding}, and a running \
                 Codex turn cannot be changed. Wait for them to finish or press Stop, then choose \
                 {choose} again."
            )));
        }
        self.unload_subagents().await
    }

    fn compaction_in_progress(&self) -> bool {
        !matches!(
            *self
                .pending_compaction
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            CompactionState::Idle
        )
    }

    fn has_running_turn(&self) -> bool {
        if self.compaction_in_progress() {
            return true;
        }
        let finished = self
            .finished_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let started = self
            .started_turn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        self.turns.borrow().active.is_some()
            || match started {
                None => false,
                Some(StartedTurn::Turn(id)) => !finished.contains(&id),
                // Written, answer unread: running until some turn of ours is seen to end.
                Some(StartedTurn::Pending) => finished.is_empty(),
            }
    }

    fn set_started_turn(&self, turn: Option<StartedTurn>) {
        *self
            .started_turn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = turn;
    }

    fn policy(&self) -> std::sync::MutexGuard<'_, super::policy::ThreadPolicy> {
        self.policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The `approvalPolicy` + `sandboxPolicy` the next `turn/start` carries, if any. Called under
    /// `turn_operation`. Reads the "Ask me" sandbox's settings the first time it is needed.
    async fn turn_policy(&self) -> Option<(Value, Value)> {
        use super::policy::Next;
        let mut next = self.policy().next();
        if next == Next::NeedAskSandbox {
            let sandbox = self.configured_sandbox().await;
            self.policy().know_ask_sandbox(sandbox);
            next = self.policy().next();
        }
        match next {
            Next::Send { approval, sandbox } => Some((approval, sandbox)),
            // `NeedAskSandbox` cannot survive `know_ask_sandbox`; `Nothing` sends nothing.
            Next::Nothing | Next::NeedAskSandbox => None,
        }
    }

    /// The "Ask me" sandbox for this folder: `workspace-write` with the person's own
    /// `[sandbox_workspace_write]` settings, via `config/read` (#1436). Never full access.
    ///
    /// **A failure is `read-only`, never full access.** "Ask me" may then ask more than
    /// `workspace-write` would; it never asks less, which is the direction #1417 cannot afford.
    async fn configured_sandbox(&self) -> Value {
        let asked = tokio::time::timeout(
            CONFIG_READ_TIMEOUT,
            self.client
                .request("config/read", json!({ "cwd": self.cwd })),
        )
        .await;
        match asked {
            Ok(Ok(answer)) => {
                super::policy::ask_sandbox_from_config(answer.get("config").unwrap_or(&Value::Null))
            }
            Ok(Err(err)) => {
                eprintln!(
                    "[cadre] codex config/read failed ({err}); \"Ask me\" restores the read-only sandbox"
                );
                super::policy::read_only()
            }
            Err(_) => {
                eprintln!(
                    "[cadre] codex did not answer config/read; \"Ask me\" restores the read-only sandbox"
                );
                super::policy::read_only()
            }
        }
    }

    /// Unload every subagent this session's Codex has loaded, so each is reloaded on its next use
    /// under the parent's policy rather than the one it was spawned with. See
    /// [`super::policy`] for the measurement. `Err` names a child that may still be loaded.
    ///
    /// **Swept until nothing new appears**, and refused if a child starts working meanwhile. The
    /// children run on their own while this waits on Codex, so one could spawn a grandchild under
    /// the bypass after the list was taken; a single pass would miss it and still report success.
    /// (Raised by an independent review.)
    async fn unload_subagents(&self) -> Result<(), AdapterError> {
        let mut unloaded = BTreeSet::new();
        for _ in 0..UNLOAD_SWEEPS {
            let (fresh, working) = {
                let tracker = self
                    .subagents
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let fresh: Vec<String> = tracker
                    .open_children()
                    .into_iter()
                    .filter(|child| !unloaded.contains(child))
                    .collect();
                (fresh, tracker.working().len())
            };
            if working > 0 {
                return Err(AdapterError::Other(format!(
                    "{working} Codex subagent(s) started working while approvals were being turned \
                     back on. Wait for them to finish or press Stop, then choose Ask for approval again."
                )));
            }
            if fresh.is_empty() {
                return Ok(());
            }
            for child in fresh {
                self.unload_subagent(&child).await?;
                unloaded.insert(child);
            }
        }
        Err(AdapterError::Other(
            "Codex kept starting subagents while approvals were being turned back on. Wait for it \
             to settle or press Stop, then choose Ask for approval again."
                .into(),
        ))
    }

    /// One child, out of memory and back into the person's thread list.
    async fn unload_subagent(&self, child: &str) -> Result<(), AdapterError> {
        let archived = tokio::time::timeout(
            SUBAGENT_STOP_BOUND,
            self.client
                .request("thread/archive", json!({ "threadId": child })),
        )
        .await;
        match archived {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => {
                return Err(AdapterError::Other(format!(
                    "subagent {child}, started while approvals were off, could not be unloaded \
                     ({err}), so it might still run without asking. Restart the agent to turn \
                     approvals back on."
                )))
            }
            Err(_) => {
                return Err(AdapterError::Other(format!(
                    "subagent {child}, started while approvals were off, did not answer being \
                     unloaded, so it might still run without asking. Restart the agent to turn \
                     approvals back on."
                )))
            }
        }
        // Back in the person's thread list. A failure here loses no safety — the child is
        // unloaded — only its place in Codex's own history, so it is said and survived. Bounded
        // all the same: this runs under `turn_operation`, and an answer that never comes would
        // hold every later message. (Raised by an independent review.)
        match tokio::time::timeout(
            SUBAGENT_STOP_BOUND,
            self.client
                .request("thread/unarchive", json!({ "threadId": child })),
        )
        .await
        {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => eprintln!("[cadre] codex subagent {child} stays archived: {err}"),
            Err(_) => eprintln!("[cadre] codex subagent {child} may stay archived: no answer"),
        }
        Ok(())
    }

    /// Wait for each `(child, turn)` to end — the acknowledgement of `turn/interrupt` is not the
    /// turn ending, and a child whose tool will not unwind is still running. `Err` names the ones
    /// that had not ended by `deadline`.
    async fn await_turn_end(
        &self,
        targets: &[(String, String)],
        deadline: tokio::time::Instant,
    ) -> Result<(), AdapterError> {
        loop {
            let still: Vec<String> = {
                let tracker = self
                    .subagents
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                targets
                    .iter()
                    .filter(|(child, turn)| tracker.active_turn(child).as_ref() == Some(turn))
                    .map(|(child, _)| child.clone())
                    .collect()
            };
            if still.is_empty() {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(AdapterError::Other(format!(
                    "{} subagent(s) may still be running: {}",
                    still.len(),
                    still.join(", ")
                )));
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }
}

#[async_trait]
impl AgentSession for CodexAppServerSession {
    fn can_compact(&self) -> bool {
        true
    }
    fn can_read_quota(&self) -> bool {
        true
    }
    async fn compact(&self) -> Result<(), AdapterError> {
        self.compact_authorized(&|| true).await
    }
    async fn compact_authorized(
        &self,
        authorized: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<(), AdapterError> {
        let _operation = self.turn_operation.lock().await;
        if !authorized() {
            return Err(AdapterError::Other(
                "context operation is no longer authorized".into(),
            ));
        }
        if self.has_running_turn()
            || !self
                .subagents
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .working()
                .is_empty()
        {
            return Err(AdapterError::Other(
                "wait for the current turn before compacting".into(),
            ));
        }
        let thread = self
            .thread_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| AdapterError::Other("Codex has no active thread".into()))?;
        // The RPC acknowledges dispatch before the turn/item stream necessarily starts.
        // Reserve before the write; only native completion/failure releases that gap.
        *self
            .pending_compaction
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = CompactionState::AwaitingTurn;
        match tokio::time::timeout(
            std::time::Duration::from_secs(30),
            self.client.request("thread/compact/start", json!({"threadId":thread})),
        ).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => {
                *self.pending_compaction.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = CompactionState::Idle;
                Err(AdapterError::Other(error))
            }
            // Timeout is an uncertain dispatch, so keep the reservation until the stream
            // settles it. Clearing it would permit overlapping work the provider may accept.
            Err(_) => Err(AdapterError::Other("Codex did not acknowledge compaction within 30 s; wait for its transcript outcome or restart the session".into())),
        }
    }

    async fn read_quota(&self) -> Result<cadre_protocol::generated::ProviderQuota, AdapterError> {
        let raw = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            self.client.request("account/rateLimits/read", json!({})),
        )
        .await
        .map_err(|_| AdapterError::Other("Codex did not report quota within 15 s".into()))?
        .map_err(AdapterError::Other)?;
        cadre_adapter::provider_quota::codex(&raw).map_err(AdapterError::Other)
    }

    /// Codex takes the level per turn (`turn/start`'s `effort`, which also holds for the turns
    /// after it), so this only records what the next `send` carries.
    ///
    /// `default` stops sending one. That does **not** undo a level an earlier turn set — the thread
    /// keeps it, and `turn/start` has no "clear" — so a client that wants the model's default back
    /// sends the level the model reports as its default (`MachineModel.defaultEffort`) instead.
    async fn set_effort(&self, effort: &str) -> Result<(), AdapterError> {
        *self
            .effort
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            (effort != "default").then(|| json!(effort));
        Ok(())
    }

    /// No-approval mode switched on a live session (#1417). Codex takes the change on the next
    /// `turn/start`, which is the only place it can be changed at all.
    ///
    /// **On** always succeeds. A turn already running keeps asking, and CADRE's gate answers each
    /// request for it exactly as before #1417 (filed `automatic`, so hidden by default); the next
    /// turn runs `never` + full access.
    ///
    /// **Off** is refused while Codex is working, because nothing can take full access away from a
    /// turn — or a subagent's turn — that started with it. Refusing is the safe and simple choice:
    /// interrupting instead would throw away a person's running reply to honour a click on a
    /// picker. At rest it unloads the subagents (they keep the sandbox they were spawned with), and
    /// the next turn carries `on-request` and the "Ask me" sandbox. Taken under `turn_operation`,
    /// so a message being sent cannot start a turn between the check and the switch.
    async fn set_approvals_bypassed(&self, bypassed: bool) -> Result<(), AdapterError> {
        let _operation = self.turn_operation.lock().await;
        if bypassed {
            self.policy().set_bypass(true);
            return Ok(());
        }
        if !self.policy().bypass() {
            return Ok(());
        }
        self.refuse_while_working("approvals off", "Ask for approval")
            .await?;
        self.policy().set_bypass(false);
        Ok(())
    }

    /// "Approve for me" (`auto`) in or out; `default` is the way out. Nothing else is a Codex mode.
    ///
    /// **Out** follows no-approval mode's rule and for its reason: a running turn, or a subagent
    /// spawned under the reviewer, keeps it, so the switch is refused until they finish, and the
    /// subagents are unloaded so none can still route a person's approval to a model.
    async fn set_permission_mode(&self, mode: &str) -> Result<(), AdapterError> {
        let _operation = self.turn_operation.lock().await;
        match mode {
            "auto" => {
                self.policy().set_auto_review(true);
                Ok(())
            }
            "default" => {
                if self.policy().auto_review() {
                    self.refuse_while_working("Approve for me on", "Ask for approval")
                        .await?;
                }
                self.policy().set_auto_review(false);
                Ok(())
            }
            other => Err(AdapterError::Other(format!(
                "Codex has no permission mode {other}"
            ))),
        }
    }

    async fn send(&self, text: &str) -> Result<(), AdapterError> {
        let _operation = self.turn_operation.lock().await;
        if self.compaction_in_progress() {
            return Err(AdapterError::Other(
                "context compaction is still in progress".into(),
            ));
        }
        let thread_id = self
            .thread_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(thread_id) = thread_id else {
            // The TypeScript returns silently here. It errors instead: a `send` that reached no
            // thread produced no turn, and a client that was told nothing renders the message as
            // sent — the same class of silent loss the PTY adapter's split-write defect was.
            return Err(AdapterError::Other(
                "this codex session has no thread, so the message was not sent".into(),
            ));
        };
        let before = self.turns.borrow().clone();
        let mut params = json!({
            "threadId": thread_id,
            "input": [{ "type": "text", "text": text, "text_elements": [] }],
        });
        let effort = self
            .effort
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(effort) = effort {
            params["effort"] = effort;
        }
        // No-approval mode, in or out (#1417). Absent when the thread already runs what the mode
        // asks for, so an ordinary turn is the request that shipped before.
        let policy = self.turn_policy().await;
        if let Some((approval, sandbox)) = &policy {
            params["approvalPolicy"] = approval.clone();
            params["sandboxPolicy"] = sandbox.clone();
            self.policy().dispatching();
        }
        // "Approve for me", in or out: the same send-once, assume-the-worst-until-accepted rule.
        let reviewer = self.policy().reviewer_next();
        if let Some(reviewer) = reviewer {
            params["approvalsReviewer"] = json!(reviewer);
            self.policy().reviewer_dispatching();
        }
        /*
          Marked before the write, and no `.await` sits between this and `request`'s first poll,
          which is what writes: so `Pending` always means "written". A completion from before this
          turn cannot be mistaken for this one's once the set is emptied here.
        */
        self.finished_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.set_started_turn(Some(StartedTurn::Pending));
        let response = match self.client.request("turn/start", params).await {
            Ok(response) => response,
            Err(err) => {
                // Refused: no turn started.
                self.set_started_turn(None);
                return Err(AdapterError::Other(err));
            }
        };
        // Only once accepted. Until then `dispatching` left the thread taken as possibly
        // unsandboxed, so a refused or abandoned `turn/start` has its override sent again.
        if let Some((approval, sandbox)) = policy {
            self.policy().applied(approval, sandbox);
        }
        if let Some(reviewer) = reviewer {
            self.policy().reviewer_applied(reviewer);
        }
        if let Some(id) = response["turn"]["id"].as_str() {
            let target = (thread_id, id.to_string());
            // A turn whose answer already says it ended is not running; an answer naming no id
            // (which the schema forbids) leaves `Pending`, retired by the next completion.
            self.set_started_turn(
                (!matches!(
                    response["turn"]["status"].as_str(),
                    Some("completed" | "failed" | "interrupted")
                ))
                .then(|| StartedTurn::Turn(id.to_string())),
            );
            // The reply may precede turn/started. Conversely, a complete short turn may have
            // arrived before the reply: never resurrect it or overwrite a newer notification.
            self.turns.send_if_modified(|state| {
                if *state == before
                    && state.completed.as_ref() != Some(&target)
                    && !matches!(
                        response["turn"]["status"].as_str(),
                        Some("completed" | "failed" | "interrupted")
                    )
                {
                    state.active = Some(target);
                    true
                } else {
                    false
                }
            });
        }
        Ok(())
    }

    /// The one adapter that can honour `scope: session`.
    ///
    /// True for **every** method this session answers, which is what makes a per-session boolean
    /// honest here even though the capability is really per method: `acceptForSession` on
    /// `item/commandExecution` and `item/fileChange`, `approved_for_session` on the legacy
    /// `execCommandApproval`/`applyPatchApproval` pair, and `"scope": "session"` on the
    /// `item/permissions` grant, which spells persistence as a field rather than a decision. See
    /// [`AgentSession::session_scoped_approvals`] for why every other adapter declines the scope
    /// rather than quietly treating it as a one-shot.
    fn session_scoped_approvals(&self) -> bool {
        true
    }

    /// The one adapter that can be asked for its MCP roster twice.
    ///
    /// `mcpServerStatus/list` is the same request the startup handler already makes, taken through
    /// the same [`harvest_roster`] — so what a person gets by pressing refresh is exactly what they
    /// would have got had a server finished starting a moment later, and there is no second reading
    /// of a roster that could disagree with the first.
    ///
    /// Awaited rather than detached, unlike the startup harvest: somebody is waiting for this one,
    /// and a failure they are not told about is a button that appears to work. It is still bounded
    /// by `MCP_LIST_TIMEOUT`, so a codex that never answers refuses rather than hangs.
    ///
    /// **A re-query, not a reconnect** — see [`AgentSession::refresh_mcp`]. A server that failed at
    /// startup is reported as failed again, which is the honest answer and the reason the panel
    /// offers a restart beside this.
    async fn refresh_mcp(&self) -> Result<(), AdapterError> {
        harvest_roster(
            &self.client,
            &self.roster,
            &self.session_mcp,
            &self.sink,
            &self.thread_id,
            Harvest::Refresh,
        )
        .await
        .map_err(AdapterError::Other)
    }

    async fn respond_permission(
        &self,
        request_id: &str,
        allow: bool,
        scope: ApprovalScope,
        by: Option<&ApprovalDecider>,
    ) -> Result<(), AdapterError> {
        // Read, decide and remove under **one** guard, and remove only once a reply exists.
        //
        // Both halves matter. A decision this session refuses must leave the request open: the
        // daemon rolls its own record back on an `Err` and re-opens the prompt
        // (`crates/cadre-daemon/src/state.rs`'s `unrecord_decision`), so an entry consumed on a
        // refusal would leave a re-opened prompt with nothing behind it and the CLI blocked
        // forever. And releasing the lock between the read and the remove would let two callers
        // both claim one approval and answer the same JSON-RPC id twice — something the single
        // `remove` this replaced could not do, so it must not be lost in the rearrangement.
        let (id, reply) = {
            let mut pending = self
                .approvals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(entry) = pending.get(request_id) else {
                // Withdrawn because the subagent that asked stopped: an answer racing that is
                // moot, not a failure. An `Err` would make the daemon roll its record back and
                // re-open a prompt nothing can answer (second review of #1034).
                if self
                    .withdrawn
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains(request_id)
                {
                    return Ok(());
                }
                return Err(AdapterError::BadRequest(format!(
                    "no tool call is waiting on {request_id} in this codex session"
                )));
            };
            // `?` leaves the entry in the map. That is the refusal path, not an oversight.
            let reply = approval_reply(entry, allow, scope, by)?;
            if allow && scope == ApprovalScope::Session {
                if let Some(key) =
                    McpToolApproval::of(&entry.method, &entry.params).and_then(|tool| tool.key())
                {
                    self.mcp_session_allows
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(key);
                }
            }
            let entry = pending
                .remove(request_id)
                .expect("the entry just read is still there");
            (entry.id, reply)
        };
        self.client.respond(&id, reply);
        Ok(())
    }

    /// Interrupt one child's turn. `turn/interrupt` on a child thread is always accepted — the
    /// direct-input check v2 applies to `turn/start` is skipped for an interrupt — so this works
    /// under both multi-agent versions. A child with no turn in flight has nothing to stop, and
    /// says so rather than pretending: its snapshot already reads `canStop: false`.
    async fn stop_subagent(&self, agent_id: &str) -> Result<(), AdapterError> {
        let turn = self
            .subagents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active_turn(agent_id);
        let Some(turn) = turn else {
            return Err(AdapterError::Other(format!(
                "subagent {agent_id} has no turn in flight to stop"
            )));
        };
        let deadline = tokio::time::Instant::now() + SUBAGENT_STOP_BOUND;
        tokio::time::timeout_at(
            deadline,
            self.client.request(
                "turn/interrupt",
                json!({ "threadId": agent_id, "turnId": turn }),
            ),
        )
        .await
        .map_err(|_| AdapterError::Other(format!("subagent {agent_id} did not answer the stop")))?
        .map_err(AdapterError::Other)?;
        self.await_turn_end(&[(agent_id.to_string(), turn)], deadline)
            .await
    }

    /// Send a direct user message to a Codex child thread (#999).
    ///
    /// If the child currently has an active turn, tries `turn/steer` first and falls back to
    /// `turn/start` if that turn finished meanwhile. When Codex runs multi-agent v2, it refuses
    /// with `"direct app-server input is not allowed for multi-agent v2 sub-agents"`, in which case
    /// we record the refusal and re-emit child snapshots with `canInput: false` so the UI falls
    /// back to **Ask the parent**.
    async fn send_subagent_input(&self, agent_id: &str, text: &str) -> Result<(), AdapterError> {
        let record_v2_refusal = |message: &str| {
            if !message
                .to_ascii_lowercase()
                .contains("direct app-server input is not allowed")
            {
                return;
            }
            let snapshots = self
                .subagents
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .mark_direct_input_refused();
            for event in snapshots {
                self.sink.push(event);
            }
        };

        let (is_open, already_refused, active_turn) = {
            let subagents = self
                .subagents
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                subagents.is_open(agent_id),
                subagents.direct_input_refused(),
                subagents.active_turn(agent_id),
            )
        };
        if !is_open {
            return Err(AdapterError::Other(format!(
                "subagent {agent_id} is not open"
            )));
        }
        if already_refused {
            return Err(AdapterError::Other(
                "direct input is not supported for Codex multi-agent v2 subagents".into(),
            ));
        }

        let input = json!([{ "type": "text", "text": text, "text_elements": [] }]);
        let deadline = tokio::time::Instant::now() + SUBAGENT_STOP_BOUND;

        if let Some(turn_id) = active_turn {
            let steer_params = json!({
                "threadId": agent_id,
                "expectedTurnId": turn_id,
                "input": input,
            });
            match tokio::time::timeout_at(deadline, self.client.request("turn/steer", steer_params))
                .await
            {
                Ok(Ok(_)) => return Ok(()),
                Ok(Err(message)) if is_no_turn_refusal(&message) => {
                    // The child's turn finished between our check and Codex's: start a new turn.
                }
                Ok(Err(message)) => {
                    record_v2_refusal(&message);
                    return Err(AdapterError::Other(message));
                }
                Err(_) => {
                    return Err(AdapterError::Other(format!(
                        "subagent {agent_id} did not answer direct input"
                    )));
                }
            }
        }

        let start_params = json!({
            "threadId": agent_id,
            "input": input,
        });
        match tokio::time::timeout_at(deadline, self.client.request("turn/start", start_params))
            .await
        {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(message)) => {
                record_v2_refusal(&message);
                Err(AdapterError::Other(message))
            }
            Err(_) => Err(AdapterError::Other(format!(
                "subagent {agent_id} did not answer direct input"
            ))),
        }
    }

    /// The session-level Stop, for the children: every child with a turn in flight is interrupted,
    /// together and under one bound, so a Codex session's Stop ends its agents as explicitly as a
    /// Claude one's does.
    async fn stop_all_subagents(&self) -> Result<usize, AdapterError> {
        let targets = self
            .subagents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active_turns();
        let mut failed = Vec::new();
        let requests = targets.iter().map(|(child, turn)| {
            self.client.request(
                "turn/interrupt",
                json!({ "threadId": child, "turnId": turn }),
            )
        });
        let deadline = tokio::time::Instant::now() + SUBAGENT_STOP_BOUND;
        let answers = tokio::time::timeout_at(deadline, futures::future::join_all(requests))
            .await
            .map_err(|_| {
                AdapterError::Other(format!(
                    "{} subagent(s) may still be running: no answer to the stop",
                    targets.len()
                ))
            })?;
        for ((child, _), answer) in targets.iter().zip(answers) {
            if let Err(why) = answer {
                failed.push(format!("{child} ({why})"));
            }
        }
        if failed.is_empty() {
            self.await_turn_end(&targets, deadline).await?;
            Ok(targets.len())
        } else {
            Err(AdapterError::Other(format!(
                "{} subagent(s) may still be running: {}",
                failed.len(),
                failed.join(", ")
            )))
        }
    }

    /// Codex has `turn/steer` (measured on codex-cli 0.163): input appended to the running turn,
    /// read at its next step, the turn neither interrupted nor restarted.
    fn can_steer(&self) -> bool {
        true
    }

    /// `turn/steer` against the turn this session knows is running.
    ///
    /// **Under `turn_operation`**, like `send` and `interrupt`, so a steer cannot name a turn a
    /// concurrent Stop is ending or slip between a `turn/start` and its answer. `expectedTurnId` is
    /// the vendor's own precondition: a turn that ended meanwhile refuses the steer rather than
    /// taking it as a new prompt. That refusal, and no turn known to be running, are
    /// [`SteerOutcome::NoTurn`] — the daemon keeps the message for the turn boundary. Codex logs the
    /// steer as a `userMessage` item at once, so it is [`SteerOutcome::Delivered`] on acceptance.
    async fn steer(&self, _steer_id: &str, text: &str) -> Result<SteerOutcome, AdapterError> {
        let _operation = self.turn_operation.lock().await;
        if self.compaction_in_progress() {
            return Ok(SteerOutcome::NoTurn);
        }
        let Some((thread_id, turn_id)) = self.turns.borrow().active.clone() else {
            return Ok(SteerOutcome::NoTurn);
        };
        if self.turns.borrow().interruption.is_some() {
            return Ok(SteerOutcome::NoTurn);
        }
        let params = json!({
            "threadId": thread_id,
            "expectedTurnId": turn_id,
            "input": [{ "type": "text", "text": text, "text_elements": [] }],
        });
        match self.client.request("turn/steer", params).await {
            Ok(_) => Ok(SteerOutcome::Delivered),
            Err(message) => {
                // The turn ended, or another took its place, between our read and Codex's.
                let still = self
                    .turns
                    .borrow()
                    .active
                    .as_ref()
                    .map(|(_, id)| id.clone());
                if is_no_turn_refusal(&message) || still.as_deref() != Some(turn_id.as_str()) {
                    Ok(SteerOutcome::NoTurn)
                } else {
                    Err(AdapterError::Other(message))
                }
            }
        }
    }

    async fn interrupt(&self) -> Result<InterruptOutcome, AdapterError> {
        // The RPC acknowledgement only accepts the request. Wait for the vendor's terminal
        // notification too; otherwise a hung tool still looks cancelled in Cadre (#646).
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let _operation = self.turn_operation.lock().await;
            let mut turns = self.turns.subscribe();
            let mut target = None;
            self.turns.send_if_modified(|state| {
                target = state.active.clone();
                if let Some(target) = &target {
                    state.interruption = Some(PendingInterrupt { target: target.clone(), terminal: None });
                    true
                } else { false }
            });
            let Some(target) = target else { return Ok(InterruptOutcome::AlreadyIdle) };
            let mut intent = InterruptGuard { turns: &self.turns, sink: &self.sink, committed: false };
            let request = self.client.request("turn/interrupt", json!({
                "threadId": target.0, "turnId": target.1,
            }));
            let confirmation = async {
                drop(turns.wait_for(|state| {
                    state.interruption.as_ref().is_some_and(|pending| pending.terminal.is_some())
                }).await.map_err(|_| AdapterError::Other(
                    "Codex closed before confirming interruption".into()))?);
                Ok::<(), AdapterError>(())
            };
            tokio::pin!(request, confirmation);
            tokio::select! {
                // A matching terminal notification is sufficient proof even if the RPC reply
                // is late. The request drop guard releases its correlation entry.
                result = &mut confirmation => { result?; }
                result = &mut request => {
                    if let Err(message) = result {
                        if self.turns.borrow().interruption.as_ref().is_none_or(|p| p.terminal.is_none()) {
                            return Err(AdapterError::Other(message));
                        }
                    }
                    confirmation.await?;
                }
            }
            if self.turns.borrow().active.is_some() {
                return Err(AdapterError::Other("a different Codex turn started while interruption was pending".into()));
            }
            intent.committed = true;
            Ok(InterruptOutcome::Confirmed)
        }).await.map_err(|_| AdapterError::Other(
            "Codex did not confirm interruption within 10s; the turn may still be running".into()
        ))?
    }

    async fn wait_for_exit(&self) -> Result<(), AdapterError> {
        self.client
            .wait_for_exit()
            .await
            .map_err(AdapterError::Other)
    }

    async fn stop(&self) -> Result<(), AdapterError> {
        self.client.close();
        // And end the stream now rather than when the killed host's pipe reaches EOF, which a
        // descendant holding that pipe would postpone for ever. See `stream_guard`.
        self.sink.close();
        Ok(())
    }

    fn vendor_session_id(&self) -> Option<String> {
        self.thread_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// The whole reply frame for one decision, or the reason this session has none to send.
///
/// **Three reply shapes, dispatched per method rather than by prefix.** `item/permissions` shares
/// the `item/` prefix with the other two v2 methods and shares **no field** with their response —
/// it takes a permission grant and defines no `decision` at all — so grouping them by
/// `starts_with("item/")` is what made every escalation reply malformed.
fn approval_reply(
    entry: &PendingApproval,
    allow: bool,
    scope: ApprovalScope,
    by: Option<&ApprovalDecider>,
) -> Result<Value, AdapterError> {
    if entry.method == PERMISSIONS_APPROVAL {
        return permissions_grant(&entry.params, allow, scope);
    }
    if entry.method == MCP_ELICITATION {
        // `scope` has no MCP form; a session-wide allow is kept by the session instead (see
        // `respond_permission`), so the reply itself is the same either way.
        return Ok(McpToolApproval::reply(allow));
    }
    // Two reply dialects (live-validated against `codex-cli 0.133`, re-verified against the schema
    // `codex-cli 0.147` generates): the v2 `item/*/requestApproval` requests deserialize a
    // `CommandExecutionRequestApprovalResponse` (`accept` | `acceptForSession` | `decline` |
    // `cancel` | …) and **REJECT** the legacy variants; the legacy
    // `execCommandApproval`/`applyPatchApproval` requests take a `ReviewDecision`
    // (`approved` | `approved_for_session` | `{denied:{rejection}}` | `timed_out` | `abort` | …).
    // Sending the wrong one is a hard rejection, not a fallback — which is why the method is
    // remembered beside the id rather than guessed.
    let decision = if entry.method.starts_with("item/") {
        json!(match (allow, scope) {
            (true, ApprovalScope::Session) => "acceptForSession",
            (true, ApprovalScope::Once) => "accept",
            (false, _) => "decline",
        })
    } else if allow {
        // `scope` is honoured here rather than dropped: `ReviewDecision` has its own persistent
        // allow, so a `session` answered with plain `"approved"` would leave `approval_resolved`
        // recording a standing rule the agent never agreed to — the exact audit-trail lie
        // `session_scoped_approvals` exists to prevent.
        json!(match scope {
            ApprovalScope::Session => "approved_for_session",
            ApprovalScope::Once => "approved",
        })
    } else {
        // `ReviewDecision::denied` is an externally-tagged object with a **required** `rejection`,
        // not a bare string — verified against the 0.147 schema. A plain `"denied"` matches none of
        // the seven variants and fails to deserialize exactly the way a legacy value sent to an
        // `item/*` method does.
        //
        // `rejection` is prompt content: the vendor shows it as why the command did not run. CADRE's
        // decision carries no free-text reason, so the honest string is the one fact we do have —
        // who refused it — worded as on the Claude path.
        json!({ "denied": { "rejection": format!(
            "{} denied this tool call in CADRE",
            cadre_adapter::pty::describe_decider(by)
        ) } })
    };
    Ok(json!({ "decision": decision }))
}

/// The `PermissionsRequestApprovalResponse` for one decision, or the reason there is none.
///
/// This response is a **grant**, not a verdict: `permissions` is required, `scope` defaults to
/// `"turn"`, and no `decision` field exists. Two consequences CADRE cannot design around.
///
/// **The allow is an echo, and that is a policy choice rather than a schema mandate.** The schema
/// would accept a narrowed profile, but CADRE's `allow` is a bare boolean that says nothing about
/// *which* permissions, so granting exactly what was asked for is the only reading that invents no
/// decision the approver never made. Said out loud here so it does not look like a considered
/// subset.
///
/// **The deny is refused, not translated.** The schema has no negative variant. The nearest thing
/// is `{"permissions": {}}`, which is schema-valid but says "granted nothing" — a statement about
/// the grant, not about the user, and strictly less than the `decline` the sibling methods carry
/// ("User denied … the agent will continue the turn"). Whether Codex reads an empty grant as a
/// refusal is **unmeasured**, so sending one would be claiming a capability on the strength of a
/// guess. Refusing costs the caller one message and tells them where the escalation *can* be
/// declined; the daemon already refuses an unhonourable `scope: "session"` the same way.
fn permissions_grant(
    params: &Value,
    allow: bool,
    scope: ApprovalScope,
) -> Result<Value, AdapterError> {
    if !allow {
        return Err(AdapterError::BadRequest(
            "this Codex request asks to widen the sandbox, and its reply carries a permission \
             grant rather than a decision — there is no way to say \"no\" that the agent would \
             read as a refusal. Decline it in the Codex TUI, or allow it here."
                .into(),
        ));
    }
    // The second fence, not the first: a request with no usable profile never becomes a prompt
    // (see the arrival check in `start`), so reaching this is the vendor changing shape underneath
    // us. Refusing beats echoing something the response schema would reject, because a rejected
    // reply leaves the CLI blocked with no way to tell why.
    let Some(requested) = requested_profile(params) else {
        return Err(AdapterError::BadRequest(
            "this Codex sandbox request named no permission profile, so there is nothing to grant \
             that would not mean something other than allowing it"
                .into(),
        ));
    };
    Ok(json!({
        "permissions": requested,
        // `once` -> `turn` is the closest the enum comes and is a **widening** on the natural
        // reading of the name: CADRE's `once` is this one escalation, `turn` is the rest of the
        // turn. Omitting the field would land on the same value by default, so the widening is
        // unavoidable rather than chosen; it is spelled out so the next reader sees it.
        "scope": match scope {
            ApprovalScope::Session => "session",
            ApprovalScope::Once => "turn",
        },
        // `strictAutoReview` omitted: CADRE has no vocabulary for it, and omitting leaves the
        // vendor's own behaviour rather than asserting a preference nobody expressed.
    }))
}

/// The `RequestPermissionProfile` an escalation asked for, if it carried one CADRE could grant.
///
/// Object-shaped is the whole check, and deliberately so. `GrantedPermissionProfile` is
/// `type: object`, so a non-object echo is invalid whatever it contains; validating *inside* it
/// would mean modelling a vendor union this module carries as `Value` on purpose (see
/// [`super::protocol`]), and a profile CADRE neither reads nor rewrites is one the vendor is
/// answering to itself.
fn requested_profile(params: &Value) -> Option<&Value> {
    params
        .get("permissions")
        .filter(|profile| profile.is_object())
}

/// The `codex` this spawns is resolved rather than left to the OS (see [`cadre_adapter::codex`]): the
/// `CADRE_CODEX_PATH` override exists precisely for machines where `codex` is not on `PATH`. A bare
/// `codex` remains the last resort, so an install the OS can find and the walk cannot is spawned
/// exactly as it is today.
fn spawn_app_server(opts: &SpawnOptions) -> Result<(Arc<dyn Transport>, String), AdapterError> {
    let deps = PathSearchDeps::host();
    let resolved = resolve_codex_app_server_command(&deps).map_err(AdapterError::Unavailable)?;
    let inherited = if opts.isolated_provider_account {
        cadre_adapter::provider_auth::without_auth(Vendor::Codex, std::env::vars().collect())
    } else {
        std::env::vars().collect()
    };
    let env = codex_app_server_env(&resolved.path_dirs, &inherited, Platform::host(), &opts.env);

    let cwd = (!opts.cwd.is_empty()).then(|| std::path::Path::new(&opts.cwd));
    let mut policy = cadre_process::sandbox::Policy::for_cwd(cwd);
    policy.forward_env = opts.env.keys().cloned().collect();
    let mut command = cadre_process::sandbox::tokio_command(&resolved.command, policy)
        .map_err(AdapterError::Io)?;
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: a GUI-launched daemon flashes a console per spawn without it, and this
        // one starts a long-lived child. See `cadre-vcs`'s git runner.
        command.creation_flags(0x0800_0000);
    }
    if opts.isolated_provider_account {
        command.arg("-c").arg("cli_auth_credentials_store=\"file\"");
    }
    command
        .arg("app-server")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        // Inherited, as the TypeScript does: the app-server writes its own diagnostics there and a
        // captured stderr nobody reads is a pipe that fills and blocks the child.
        .stderr(std::process::Stdio::inherit());
    // **Only when there is one**, the rule the deleted Rust Claude driver's `ClaudeOptions::cwd`
    // applied, for a measured reason: `SpawnOptions::default().cwd` is `""`, and `current_dir("")`
    // fails the spawn outright (`os error 123` on Windows) rather than inheriting. No caller passes
    // a defaulted `SpawnOptions` here today; the claude side had exactly one and it cost every
    // model refresh on that platform. (The Claude host driver's `spawn_host` in
    // `claude_host/adapter.rs` calls `current_dir` unconditionally as of #1182.)
    if !opts.cwd.is_empty() {
        command.current_dir(&opts.cwd);
    }
    if let Some(env) = env {
        // Omitted unless there is something to carry, so the child keeps inheriting this process's
        // environment as it always has rather than receiving a snapshot of it.
        command.env_clear().envs(env);
    }

    let mut child = command.spawn().map_err(|err| {
        // A spawn failure is reported asynchronously in Node, long after resolution returned; here
        // it is synchronous, so the prepared diagnosis is raised at the one place that has it.
        AdapterError::Unavailable(codex_spawn_error(&err, &resolved, &opts.cwd))
    })?;

    let stdin = child.stdin.take().ok_or_else(|| {
        AdapterError::Other("the codex app-server was started without a stdin pipe".into())
    })?;
    let stdout = child.stdout.take().ok_or_else(|| {
        AdapterError::Other("the codex app-server was started without a stdout pipe".into())
    })?;
    // The resolved command travels back with the transport so the version probe asks about the
    // binary this session is actually driving — not about whatever a second `PATH` walk would find.
    Ok((
        Arc::new(ChildTransport::new(child, stdin, stdout)),
        resolved.command,
    ))
}

/// A child-process failure turned into something the operator can act on.
fn codex_spawn_error(
    error: &std::io::Error,
    resolved: &CodexAppServerCommand,
    cwd: &str,
) -> String {
    // **Asked before the lookup failure**, because a working directory that does not exist produces
    // `NotFound` on POSIX — the same kind a missing executable does — and would otherwise be answered
    // with the prepared "install Codex" diagnosis for a Codex that is installed. `Command::spawn`
    // attributes a directory it could not enter to the program; only a `stat` can tell the two apart,
    // and this path has already failed so it can afford one.
    //
    // A `--machine` spawn names a directory on the *far* machine, so this is what a client on one
    // host sees after naming a path shaped for another — and "Check the installation" sent them to
    // the wrong place entirely.
    // `metadata`, not `is_dir`: the latter answers `false` for a cwd that is a *file* and for a
    // `stat` it could not perform at all, so it would report "does not exist" about a path that is
    // there. Only the two cases this can establish are claimed; anything else falls through to the
    // diagnoses below, which is where it was before. (Raised by an independent review.)
    if !cwd.is_empty() {
        let problem = match std::fs::metadata(cwd) {
            Ok(found) if found.is_dir() => None,
            Ok(_) => Some("is not a directory"),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some("does not exist"),
            Err(_) => None,
        };
        if let Some(problem) = problem {
            return format!(
                "Could not start the Codex CLI: the working directory {cwd} {problem} on this \
                 machine."
            );
        }
    }
    if let Some(prepared) = &resolved.lookup_failure {
        if error.kind() == std::io::ErrorKind::NotFound
            || error.kind() == std::io::ErrorKind::InvalidInput
        {
            return prepared.clone();
        }
    }
    format!(
        "Could not start the Codex CLI at {}: {error}. Check the installation, or set \
         {CODEX_PATH_ENV} to the executable to use.",
        resolved.command
    )
}

/// Line-delimited JSON over a child's stdio.
#[derive(Debug)]
struct ChildTransport {
    outbound: tokio::sync::mpsc::UnboundedSender<Value>,
    inbound: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<Value>>,
    lifetime: cadre_adapter::child_lifetime::ChildLifetime,
}

impl ChildTransport {
    fn new(
        child: tokio::process::Child,
        mut stdin: tokio::process::ChildStdin,
        stdout: tokio::process::ChildStdout,
    ) -> Self {
        let (outbound_tx, mut outbound_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt as _;
            while let Some(message) = outbound_rx.recv().await {
                let mut line = message.to_string();
                line.push('\n');
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    return;
                }
                let _ = stdin.flush().await;
            }
        });

        let (inbound_tx, inbound_rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            use tokio::io::AsyncBufReadExt as _;
            let mut lines = tokio::io::BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                // Non-JSON lines are ignored: the app-server has been observed printing
                // human-readable notices on stdout, and one of those must not end the session.
                if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                    if inbound_tx.send(value).is_err() {
                        return;
                    }
                }
            }
        });

        Self {
            outbound: outbound_tx,
            inbound: tokio::sync::Mutex::new(inbound_rx),
            lifetime: cadre_adapter::child_lifetime::ChildLifetime::new(child),
        }
    }
}

#[async_trait]
impl Transport for ChildTransport {
    fn send(&self, message: &Value) {
        let _ = self.outbound.send(message.clone());
    }

    async fn recv(&self) -> Option<Value> {
        self.inbound.lock().await.recv().await
    }

    async fn wait_for_exit(&self) -> Result<(), String> {
        self.lifetime.wait().await
    }

    fn close(&self) {
        self.lifetime.close();
    }
}

fn id_key(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answer the handshake the way `codex-cli 0.133` does, so `start()` can complete.
    async fn handshake(transport: &Arc<ScriptedTransport>, thread_id: &str) {
        assert!(transport.wrote(1).await, "initialize was never sent");
        transport.feed(json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
        assert!(
            transport.wrote(3).await,
            "initialized + thread/start were never sent"
        );
        transport.feed(
            json!({ "jsonrpc": "2.0", "id": 2, "result": { "thread": { "id": thread_id } } }),
        );
    }

    async fn started(
        opts: SpawnOptions,
        thread_id: &str,
    ) -> (Arc<ScriptedTransport>, Box<dyn AgentSession>, Events) {
        let transport = ScriptedTransport::new(None);
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let feeding = Arc::clone(&transport);
        let thread = thread_id.to_string();
        let driver = tokio::spawn(async move { handshake(&feeding, &thread).await });
        let (session, events) = adapter
            .start(opts)
            .await
            .expect("the handshake to complete");
        driver.await.unwrap();
        (transport, session, events)
    }

    #[tokio::test]
    async fn waiting_compaction_rechecks_authority_before_dispatch() {
        let provider = codex(
            answer("never", json!({"type":"dangerFullAccess"})),
            Some(json!({"sandbox_mode":"read-only"})),
            false,
        );
        let (transport, session, _events, _provider) =
            started_against(bypassing("/repo"), move |method, params| match method {
                "thread/unarchive" => None,
                "thread/compact/start" => Some(Ok(json!({}))),
                _ => provider(method, params),
            })
            .await;
        idle_child(&transport, "child-1").await;
        let session = Arc::new(session);
        let switching = Arc::clone(&session);
        let switch = tokio::spawn(async move { switching.set_approvals_bypassed(false).await });
        let held = spin_for(|| frames(&transport, "thread/unarchive").pop())
            .await
            .unwrap();
        let allowed = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let authorized = || allowed.load(std::sync::atomic::Ordering::SeqCst);
        let attempt = session.compact_authorized(&authorized);
        tokio::pin!(attempt);
        assert!(futures::poll!(attempt.as_mut()).is_pending());
        allowed.store(false, std::sync::atomic::Ordering::SeqCst);
        transport.feed(json!({"id":held["id"],"result":{}}));
        switch.await.unwrap().unwrap();
        let outcome = attempt.await;
        assert!(outcome.is_err(), "revoked operation was dispatched");
        assert!(!transport
            .sent()
            .iter()
            .any(|v| v["method"] == "thread/compact/start"));
        session.stop().await.unwrap();
    }

    #[tokio::test]
    async fn a_compaction_turn_cannot_receive_steered_user_input() {
        let (transport, session, mut events) =
            started(SpawnOptions::new("/repo"), "our-thread").await;
        let session = Arc::new(session);
        let compact = Arc::clone(&session);
        let task = tokio::spawn(async move { compact.compact().await });
        let request = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "thread/compact/start")
        })
        .await
        .unwrap();
        transport.feed(json!({"id":request["id"],"result":{}}));
        task.await.unwrap().unwrap();
        transport.feed(json!({"method":"turn/started","params":{"threadId":"our-thread","turn":{"id":"compact-a"}}}));
        tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap();
        let steer = Arc::clone(&session);
        let task = tokio::spawn(async move { steer.steer("q-1", "ordinary input").await });
        tokio::task::yield_now().await;
        if let Some(request) = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "turn/steer")
        })
        .await
        {
            transport.feed(json!({"id":request["id"],"result":{}}));
        }
        assert_eq!(task.await.unwrap().unwrap(), SteerOutcome::NoTurn);
        assert!(!transport.sent().iter().any(|v| v["method"] == "turn/steer"));
        session.stop().await.unwrap();
    }

    #[tokio::test]
    async fn context_compaction_and_quota_use_native_rpcs_not_turn_prompts() {
        let (transport, session, _events) = started(SpawnOptions::new("/repo"), "our-thread").await;
        let task = tokio::spawn(async move {
            session.compact().await.unwrap();
            let quota = session.read_quota().await.unwrap();
            assert_eq!(quota.windows[0].used_percent, Some(42.0));
            session
        });
        let request = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "thread/compact/start")
        })
        .await
        .unwrap();
        assert_eq!(request["params"], json!({"threadId":"our-thread"}));
        transport.feed(json!({"id":request["id"],"result":{}}));
        let request = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "account/rateLimits/read")
        })
        .await
        .unwrap();
        transport.feed(json!({"id":request["id"],"result":{"rateLimits":{"primary":{"usedPercent":42,"windowDurationMins":300}}}}));
        let session = task.await.unwrap();
        assert!(!transport.sent().iter().any(|v| v["method"] == "turn/start"));
        session.stop().await.unwrap();
    }

    #[tokio::test]
    async fn compaction_reservation_survives_ack_until_its_own_turn_completes() {
        let (transport, session, mut events) =
            started(SpawnOptions::new("/repo"), "our-thread").await;
        let session = Arc::new(session);
        let compact = Arc::clone(&session);
        let task = tokio::spawn(async move { compact.compact().await });
        let request = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "thread/compact/start")
        })
        .await
        .unwrap();
        transport.feed(json!({"id":request["id"],"result":{}}));
        task.await.unwrap().unwrap();
        assert!(session.compact().await.is_err());
        assert!(tokio::time::timeout(
            std::time::Duration::from_secs(1),
            session.send("a new prompt")
        )
        .await
        .unwrap()
        .is_err());
        assert!(!transport.sent().iter().any(|v| v["method"] == "turn/start"));
        for method in ["turn/started", "turn/completed"] {
            transport.feed(json!({"method":method,"params":{"threadId":"our-thread","turn":{"id":"compact-a"}}}));
        }
        async fn completed(events: &mut Events) {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while let Some(event) = events.recv().await {
                    if event.data["phase"] == "turn/completed" {
                        return;
                    }
                }
                panic!("stream ended before compaction completed");
            })
            .await
            .unwrap();
        }
        completed(&mut events).await;
        let compact = Arc::clone(&session);
        let count = transport.sent().len();
        let task = tokio::spawn(async move { compact.compact().await });
        let request = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .skip(count)
                .find(|v| v["method"] == "thread/compact/start")
        })
        .await
        .unwrap();
        transport.feed(json!({"id":request["id"],"result":{}}));
        task.await.unwrap().unwrap();
        // A's redundant terminals do not settle B, even before B starts.
        transport.feed(json!({"method":"thread/compacted","params":{"threadId":"our-thread"}}));
        transport.feed(json!({"method":"turn/completed","params":{"threadId":"our-thread","turn":{"id":"compact-a"}}}));
        completed(&mut events).await;
        assert!(tokio::time::timeout(
            std::time::Duration::from_secs(1),
            session.send("must still wait for B")
        )
        .await
        .unwrap()
        .is_err());
        for (method, id) in [
            ("turn/started", "compact-b"),
            ("turn/started", "compact-a"),
            ("turn/completed", "compact-b"),
        ] {
            transport
                .feed(json!({"method":method,"params":{"threadId":"our-thread","turn":{"id":id}}}));
        }
        completed(&mut events).await;
        // Provider refusals release immediately, allowing another dispatch.
        for _ in 0..2 {
            let compact = Arc::clone(&session);
            let count = transport.sent().len();
            let task = tokio::spawn(async move { compact.compact().await });
            let request = spin_for(|| {
                transport
                    .sent()
                    .into_iter()
                    .skip(count)
                    .find(|v| v["method"] == "thread/compact/start")
            })
            .await
            .unwrap();
            transport
                .feed(json!({"id":request["id"],"error":{"code":-32600,"message":"not ready"}}));
            assert!(task.await.unwrap().is_err());
        }
        session.stop().await.unwrap();
    }

    /// Drain `events` to its end, or report that it never ended.
    async fn stream_ends(events: &mut Events) -> bool {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while events.recv().await.is_some() {}
        })
        .await
        .is_ok()
    }

    /// **The event stream ends when Codex does, while the session is still held.** The session
    /// keeps a sink to push through, so the stream used to stay open for as long as the session
    /// lived; the daemon holds a session until its stream ends, so shutdown with a live Codex chat
    /// hung for ever, and a Codex that died on its own left the chat reading `running`.
    #[tokio::test]
    async fn the_event_stream_ends_when_codex_exits_on_its_own() {
        let (transport, _session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.end();
        assert!(
            stream_ends(&mut events).await,
            "the stream outlived the Codex it reports on"
        );
    }

    /// The same, through `stop`: what the daemon calls on shutdown and on every take-over.
    #[tokio::test]
    async fn the_event_stream_ends_after_stop() {
        let (_transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        session.stop().await.expect("stop");
        assert!(
            stream_ends(&mut events).await,
            "stop left the event stream open"
        );
    }

    async fn issue_646_start_turn(transport: &ScriptedTransport, events: &mut Events, turn: &str) {
        transport.feed(json!({ "method": "turn/started", "params": {
            "threadId": "t-1", "turn": { "id": turn, "status": "inProgress" }
        } }));
        while events.recv().await.unwrap().data["phase"] != "turn/started" {}
    }

    /// **A steer names the running turn** (#1443): `turn/steer` with `expectedTurnId`, accepted as
    /// delivered, and nothing interrupted or started.
    #[tokio::test]
    async fn a_steer_is_sent_to_the_running_turn_and_delivered() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        assert!(session.can_steer());
        issue_646_start_turn(&transport, &mut events, "turn-1").await;
        let session: Arc<dyn AgentSession> = Arc::from(session);
        let steering = Arc::clone(&session);
        let task = tokio::spawn(async move { steering.steer("q1", "only Source").await });
        let request = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "turn/steer")
        })
        .await
        .expect("the steer must reach Codex");
        assert_eq!(
            request["params"],
            json!({
                "threadId": "t-1",
                "expectedTurnId": "turn-1",
                "input": [{ "type": "text", "text": "only Source", "text_elements": [] }],
            })
        );
        transport.feed(json!({ "id": request["id"], "result": { "turnId": "turn-1" } }));
        assert_eq!(task.await.unwrap().unwrap(), SteerOutcome::Delivered);
        assert!(
            !transport
                .sent()
                .iter()
                .any(|v| v["method"] == "turn/start" || v["method"] == "turn/interrupt"),
            "a steer neither starts nor interrupts a turn"
        );
        session.stop().await.unwrap();
    }

    /// With no turn running there is nothing to steer, and nothing is sent: the daemon keeps it.
    #[tokio::test]
    async fn a_steer_with_no_running_turn_is_not_sent() {
        let (transport, session, _events) = started(SpawnOptions::new("/repo"), "t-1").await;
        assert_eq!(
            session.steer("q1", "only Source").await.unwrap(),
            SteerOutcome::NoTurn
        );
        assert!(!transport.sent().iter().any(|v| v["method"] == "turn/steer"));
        session.stop().await.unwrap();
    }

    /// **The turn ended first** — Codex's own refusal (`no active turn to steer`, measured on
    /// codex-cli 0.163) is `NoTurn`, not an error, so the message falls back to the queue.
    #[tokio::test]
    async fn a_steer_refused_for_no_active_turn_falls_back_to_the_queue() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        issue_646_start_turn(&transport, &mut events, "turn-1").await;
        let session: Arc<dyn AgentSession> = Arc::from(session);
        let steering = Arc::clone(&session);
        let task = tokio::spawn(async move { steering.steer("q1", "only Source").await });
        let request = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "turn/steer")
        })
        .await
        .unwrap();
        transport.feed(json!({ "id": request["id"], "error": {
            "code": -32600, "message": "no active turn to steer"
        } }));
        assert_eq!(task.await.unwrap().unwrap(), SteerOutcome::NoTurn);
        session.stop().await.unwrap();
    }

    #[tokio::test]
    async fn issue_646_interrupt_sends_the_active_turn_and_waits_for_completion() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        issue_646_start_turn(&transport, &mut events, "turn-1").await;
        let task = tokio::spawn(async move {
            let result = session.interrupt().await;
            (session, result)
        });
        let request = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "turn/interrupt")
        })
        .await
        .expect("Stop must reach Codex");
        assert_eq!(
            request["params"],
            json!({ "threadId": "t-1", "turnId": "turn-1" })
        );
        transport.feed(json!({ "id": request["id"], "result": {} }));
        transport.feed(json!({ "method": "turn/completed", "params": {
            "threadId": "other-thread", "turn": { "id": "turn-1", "status": "interrupted" }
        } }));
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        assert!(
            !task.is_finished(),
            "RPC acknowledgement or another thread cannot confirm cancellation"
        );
        transport.feed(json!({ "method": "turn/completed", "params": {
            "threadId": "t-1", "turn": { "id": "turn-1", "status": "interrupted" }
        } }));
        let (session, result) = task.await.unwrap();
        result.unwrap();
        session.interrupt().await.unwrap(); // Idle remains usable and sends no stale interrupt.
        assert_eq!(
            transport
                .sent()
                .iter()
                .filter(|v| v["method"] == "turn/interrupt")
                .count(),
            1
        );
        session.stop().await.unwrap();
    }

    #[tokio::test]
    async fn issue_646_stop_during_turn_start_waits_for_the_turn_id() {
        for notification_first in [false, true] {
            let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
            let session: Arc<dyn AgentSession> = Arc::from(session);
            let sending = Arc::clone(&session);
            let send = tokio::spawn(async move { sending.send("hello").await });
            let request = spin_for(|| {
                transport
                    .sent()
                    .into_iter()
                    .find(|v| v["method"] == "turn/start")
            })
            .await
            .unwrap();
            let stopping = Arc::clone(&session);
            let stop = tokio::spawn(async move { stopping.interrupt().await });
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            assert!(!stop.is_finished(), "a pending start is not an idle turn");
            if notification_first {
                issue_646_start_turn(&transport, &mut events, "turn-1").await;
            }
            transport
                .feed(json!({ "id": request["id"], "result": { "turn": { "id": "turn-1" } } }));
            send.await.unwrap().unwrap();
            let request = spin_for(|| {
                transport
                    .sent()
                    .into_iter()
                    .find(|v| v["method"] == "turn/interrupt")
            })
            .await
            .unwrap();
            assert_eq!(request["params"]["turnId"], "turn-1");
            if !notification_first {
                issue_646_start_turn(&transport, &mut events, "turn-1").await;
            }
            transport.feed(json!({ "id": request["id"], "result": {} }));
            transport.feed(json!({ "method": "turn/completed", "params": {
            "threadId": "t-1", "turn": { "id": "turn-1", "status": "interrupted" }
        } }));
            stop.await.unwrap().unwrap();
            session.stop().await.unwrap();
        }
    }

    #[tokio::test]
    async fn issue_646_a_new_turn_is_not_confirmation_of_the_interrupted_turn() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        issue_646_start_turn(&transport, &mut events, "turn-1").await;
        let task = tokio::spawn(async move { session.interrupt().await });
        let request = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "turn/interrupt")
        })
        .await
        .unwrap();
        transport.feed(json!({ "id": request["id"], "result": {} }));
        issue_646_start_turn(&transport, &mut events, "turn-2").await;
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        assert!(!task.is_finished());
        transport.feed(json!({ "method": "turn/completed", "params": {
            "threadId": "t-1", "turn": { "id": "turn-1", "status": "interrupted" }
        } }));
        assert!(task
            .await
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("different Codex turn"));
        transport.close();
    }

    #[tokio::test]
    async fn issue_646_confirmation_survives_other_completions_without_a_late_settle() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        issue_646_start_turn(&transport, &mut events, "turn-1").await;
        let task = tokio::spawn(async move { session.interrupt().await });
        spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "turn/interrupt")
        })
        .await
        .unwrap();
        // No RPC acknowledgement: the matching terminal notification is still proof. Another
        // completion must not erase it before the waiter runs on this current-thread runtime.
        for (method, id) in [
            ("turn/completed", "turn-1"),
            ("turn/started", "turn-2"),
            ("turn/completed", "turn-2"),
        ] {
            transport.feed(json!({ "method": method, "params": {
                "threadId": "t-1", "turn": { "id": id, "status": "completed" }
            } }));
        }
        tokio::time::timeout(std::time::Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        while let Ok(Some(event)) =
            tokio::time::timeout(std::time::Duration::from_millis(10), events.recv()).await
        {
            assert!(
                !(event.data["phase"] == "turn/completed"
                    && event.data["detail"]["turn"]["id"] == "turn-1"),
                "the daemon must not consume a second settle for the requested Stop"
            );
        }
        transport.close();
    }

    #[tokio::test]
    async fn issue_646_a_failed_interrupt_does_not_discard_a_racing_terminal() {
        let (sink, mut events) = queue::channel();
        let target = ("t-1".to_string(), "turn-1".to_string());
        let terminal =
            json!({ "threadId": "t-1", "turn": { "id": "turn-1", "status": "completed" } });
        let (turns, _) = tokio::sync::watch::channel(TurnState {
            active: None,
            completed: Some(target.clone()),
            interruption: Some(PendingInterrupt {
                target,
                terminal: Some(terminal),
            }),
        });
        // This is the ordering where the RPC failure check won, then a completion arrived,
        // then the request scope exited. The terminal must reach the daemon on the error path.
        drop(InterruptGuard {
            turns: &turns,
            sink: &sink,
            committed: false,
        });
        let event = events.recv().await.unwrap();
        assert_eq!(event.data["phase"], "turn/completed");
        assert_eq!(event.data["detail"]["turn"]["id"], "turn-1");
        assert!(turns.borrow().interruption.is_none());
    }

    #[tokio::test]
    async fn issue_646_interrupt_reports_rpc_failure() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        issue_646_start_turn(&transport, &mut events, "turn-1").await;
        let task = tokio::spawn(async move { session.interrupt().await });
        let request = spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|v| v["method"] == "turn/interrupt")
        })
        .await
        .expect("Stop must reach Codex");
        transport.feed(
            json!({ "id": request["id"], "error": { "code": -1, "message": "interrupt refused" } }),
        );
        assert!(task
            .await
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("interrupt refused"));
        transport.close();
    }

    #[tokio::test]
    async fn issue_646_interrupt_timeout_is_an_error_not_a_cancellation() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        issue_646_start_turn(&transport, &mut events, "turn-1").await;
        tokio::time::pause();
        let task = tokio::spawn(async move { session.interrupt().await });
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(std::time::Duration::from_secs(20)).await;
        assert!(task
            .await
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("confirm"));
        transport.close();
    }

    /// `started`, plus a scripted version probe, so the reported build can be asserted without a
    /// `codex` on the machine.
    async fn started_reporting(
        version_line: Result<String, String>,
    ) -> (Box<dyn AgentSession>, Events) {
        let transport = ScriptedTransport::new(None);
        let probe = Arc::new(cadre_adapter::version::VersionProbe::scripted(
            move |_| version_line.clone(),
            |_| {
                Some(cadre_adapter::version::Stamp {
                    len: 1,
                    modified_ms: 0,
                })
            },
        ));
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport))
            .with_versions(probe, "/usr/bin/codex");
        let feeding = Arc::clone(&transport);
        let driver = tokio::spawn(async move { handshake(&feeding, "t-1").await });
        let (session, events) = adapter.start(SpawnOptions::new("/repo")).await.unwrap();
        driver.await.unwrap();
        (session, events)
    }

    #[tokio::test]
    async fn the_first_event_of_a_session_says_what_it_is_running_against() {
        // Before the handshake, so a transcript opens with the fact every later frame has to be
        // read against. Use a distant future fixture so updating the recorded build keeps testing ahead drift.
        let (_session, mut events) = started_reporting(Ok("codex-cli 99.0.0".into())).await;
        let first = events.recv().await.unwrap();
        assert_eq!(first.kind, EventKind::Status);
        assert_eq!(first.data["phase"], json!("vendor_version"));
        assert_eq!(first.data["vendor"], json!("codex"));
        assert_eq!(first.data["version"], json!("99.0.0"));
        assert_eq!(first.data["drift"], json!("ahead"));
        assert_eq!(
            first.data["recordedAgainst"],
            json!(contract::RECORDED_AGAINST)
        );
    }

    #[tokio::test]
    async fn a_version_that_cannot_be_read_still_starts_the_session() {
        // The whole non-fatality promise, asserted where it would be broken: an unrecognised
        // version is normal after a vendor update, so the session must run anyway.
        let (session, mut events) = started_reporting(Err("no such file".into())).await;
        let first = events.recv().await.unwrap();
        assert_eq!(first.data["drift"], json!("unknown"));
        assert_eq!(
            session.vendor_session_id().as_deref(),
            Some("t-1"),
            "the session still started"
        );
    }

    #[tokio::test]
    async fn the_handshake_reports_the_actual_model_and_reasoning_effort() {
        let transport = ScriptedTransport::new(None);
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let feeding = Arc::clone(&transport);
        let driver = tokio::spawn(async move {
            assert!(feeding.wrote(1).await);
            feeding.feed(json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
            assert!(feeding.wrote(3).await);
            feeding.feed(json!({ "jsonrpc": "2.0", "id": 2, "result": {
                "thread": { "id": "t-1" }, "model": "gpt-5.6-sol", "modelReasoningEffort": "high"
            } }));
        });
        let (_session, mut events) = adapter.start(SpawnOptions::new("/repo")).await.unwrap();
        driver.await.unwrap();
        let event = events.recv().await.unwrap();
        assert_eq!(event.kind, EventKind::Status);
        assert_eq!(
            event.data,
            json!({ "phase": "session_metadata", "model": "gpt-5.6-sol", "reasoningEffort": "high" })
        );
    }

    #[tokio::test]
    async fn the_handshake_is_initialize_then_initialized_then_thread_start() {
        // Verified against codex-cli 0.133. Getting the order wrong leaves a session with no
        // thread, which then silently sends nothing.
        let (transport, session, _events) = started(SpawnOptions::new("/repo"), "t-1").await;
        let methods: Vec<String> = transport
            .sent()
            .iter()
            .filter_map(|m| m.get("method").and_then(Value::as_str).map(str::to_string))
            .collect();
        // The **first three**, not the whole list: `model/list` is fired from a detached task after
        // `init` returns, so whether it has been written by the time this reads `sent()` is a race.
        // What this test is about is the order of the three that a thread depends on.
        assert_eq!(methods[..3], ["initialize", "initialized", "thread/start"]);
        assert_eq!(session.vendor_session_id().as_deref(), Some("t-1"));
    }

    /// Plugin skills reach Codex as an extra skill root **before** the thread starts, and a Codex
    /// that refuses the method still starts the thread: the chat runs, without the skills.
    #[tokio::test]
    async fn plugin_skills_are_a_skill_root_set_before_the_thread_and_a_refusal_is_survived() {
        let transport = ScriptedTransport::new(None);
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let feeding = Arc::clone(&transport);
        let driver = tokio::spawn(async move {
            assert!(feeding.wrote(1).await, "initialize was never sent");
            feeding.feed(json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
            assert!(feeding.wrote(3).await, "the skill root was never set");
            feeding.feed(json!({ "jsonrpc": "2.0", "id": 2,
                "error": { "code": -32601, "message": "method not found" } }));
            assert!(feeding.wrote(4).await, "thread/start was never sent");
            feeding.feed(
                json!({ "jsonrpc": "2.0", "id": 3, "result": { "thread": { "id": "t-s" } } }),
            );
        });
        let mut opts = SpawnOptions::new("/repo");
        opts.skills_dir = Some(std::path::PathBuf::from("/state/agent-skills/abc"));
        let (session, _events) = adapter.start(opts).await.expect("the thread to start");
        driver.await.unwrap();
        let sent = transport.sent();
        let methods: Vec<&str> = sent.iter().filter_map(|m| m["method"].as_str()).collect();
        assert_eq!(
            methods[..4],
            [
                "initialize",
                "initialized",
                "skills/extraRoots/set",
                "thread/start"
            ]
        );
        let root = std::path::Path::new("/state/agent-skills/abc").join("skills");
        assert_eq!(
            sent[2]["params"]["extraRoots"],
            json!([root.to_string_lossy()])
        );
        assert_eq!(session.vendor_session_id().as_deref(), Some("t-s"));
    }

    fn with_mcp(servers: Value) -> SpawnOptions {
        let mut opts = SpawnOptions::new("/repo");
        opts.mcp_servers = serde_json::from_value(servers).unwrap();
        opts
    }

    #[tokio::test]
    async fn provider_probes_are_ephemeral_but_ordinary_threads_keep_the_default() {
        for persist in [None, Some(true), Some(false)] {
            let mut opts = SpawnOptions::new("/repo");
            if let Some(value) = persist {
                opts.args.insert("persistSession".into(), json!(value));
            }
            let (transport, _session, _events) = started(opts, "probe-thread").await;
            let sent = transport.sent();
            let start = sent.iter().find(|m| m["method"] == "thread/start").unwrap();
            assert_eq!(
                start["params"].get("ephemeral"),
                (persist == Some(false)).then_some(&json!(true))
            );
        }
    }

    #[tokio::test]
    async fn an_internal_reasoning_effort_reaches_turn_start_and_is_otherwise_omitted() {
        for effort in [None, Some("low")] {
            let mut opts = SpawnOptions::new("/repo");
            if let Some(value) = effort {
                opts.args.insert("reasoningEffort".into(), json!(value));
            }
            let (transport, session, _events) = started(opts, "effort-thread").await;
            let _ = tokio::time::timeout(std::time::Duration::from_millis(500), session.send("hi"))
                .await;
            let sent = transport.sent();
            let turn = sent
                .iter()
                .find(|m| m["method"] == "turn/start")
                .expect("turn/start was sent");
            assert_eq!(
                turn["params"].get("effort"),
                effort.map(|e| json!(e)).as_ref()
            );
        }
    }

    /// Drain events until one of `kind` arrives, or give up.
    async fn next_of(
        events: &mut Events,
        kind: EventKind,
    ) -> cadre_adapter::types::NormalizedEvent {
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .unwrap_or_else(|_| panic!("no {kind:?} event arrived"))
                .expect("the event stream closed");
            if event.kind == kind {
                return event;
            }
        }
    }

    /*
        **The codex half of the fix `SpawnArgs.mcpServers` needed.** This driver never read the
        field: a spawn naming MCP servers against codex was accepted, priced as a T1 rebind,
        recorded on the binding — and had no effect whatsoever. Now the servers ride `thread/start`
        as a per-thread `config` override in `config.toml`'s own vocabulary, which is what
        `codex-cli 0.149.1` was measured to start servers from.
    */

    #[tokio::test]
    async fn a_chosen_effort_rides_the_next_turn_and_default_stops_sending_one() {
        let (transport, session, _events) =
            started(SpawnOptions::new("/repo"), "set-effort-thread").await;
        let bound = std::time::Duration::from_millis(500);
        session.set_effort("xhigh").await.expect("set_effort");
        let _ = tokio::time::timeout(bound, session.send("first")).await;
        session.set_effort("default").await.expect("set_effort");
        let _ = tokio::time::timeout(bound, session.send("second")).await;
        let turns: Vec<Value> = transport
            .sent()
            .into_iter()
            .filter(|frame| frame["method"] == "turn/start")
            .collect();
        assert_eq!(turns[0]["params"].get("effort"), Some(&json!("xhigh")));
        assert_eq!(turns[1]["params"].get("effort"), None);
    }
    #[tokio::test]
    async fn the_mcp_servers_ride_thread_start_as_a_config_override() {
        let opts = with_mcp(json!({
            "weather": { "command": "npx", "args": ["-y", "weather-mcp"] },
            "docs": { "type": "http", "url": "https://docs.example/mcp" },
        }));
        let (transport, _session, _events) = started(opts, "t-1").await;
        let sent = transport.sent();
        let start = sent
            .iter()
            .find(|m| m.get("method") == Some(&json!("thread/start")))
            .expect("thread/start");
        assert_eq!(
            start["params"]["config"],
            json!({ "mcp_servers": {
                "docs": { "url": "https://docs.example/mcp" },
                "weather": { "command": "npx", "args": ["-y", "weather-mcp"] },
            } }),
            "{start}"
        );

        // And none when nothing was named: the request that shipped before, byte for byte.
        let (transport, _session, _events) = started(SpawnOptions::new("/repo"), "t-2").await;
        let sent = transport.sent();
        let start = sent
            .iter()
            .find(|m| m.get("method") == Some(&json!("thread/start")))
            .unwrap();
        assert!(start["params"].get("config").is_none(), "{start}");
    }

    /// Refused by name, with the fix in the message, and before the transport is touched. Codex's
    /// HTTP client is streamable-HTTP only; handing it an SSE URL fails a handshake with an error
    /// about the wrong thing, long after the spawn reported success.
    ///
    /// What this proves is bounded, and said so: a scripted transport has no process to spawn, so
    /// "nothing was written" is the assertion, and "no child was started" rests on the refusal
    /// sitting *above* the `match &self.connect` in `start()` — by construction, not by this test.
    /// (An independent review pointed out the earlier name claimed the second.)
    #[tokio::test]
    async fn an_sse_server_is_refused_before_the_transport_is_touched() {
        let transport = ScriptedTransport::new(None);
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let err = adapter
            .start(with_mcp(
                json!({ "events": { "type": "sse", "url": "https://e/sse" } }),
            ))
            .await
            .unwrap_err();
        assert!(matches!(err, AdapterError::BadRequest(_)), "{err}");
        assert!(err.to_string().contains("events"), "{err}");
        assert!(
            transport.sent().is_empty(),
            "nothing may be written for a request that is refused"
        );
    }

    /*
        **What codex says about its servers reaches the daemon as a roster**, folded from the
        per-server notifications and topped up from `mcpServerStatus/list`. The frames are the
        recorded 0.149.1 sequence: `starting` for each, then `failed` with the vendor's message
        for the one whose binary did not exist, then `ready` for the user's own server — at which
        point the list is asked, for this thread, and its tool count is folded in.
    */
    #[tokio::test]
    async fn startup_notifications_become_a_roster_and_a_ready_server_is_counted() {
        let opts = with_mcp(json!({ "probe": { "command": "definitely-not-a-real-binary" } }));
        let (transport, _session, mut events) = started(opts, "t-9").await;
        let notify = |name: &str, status: &str, error: Option<&str>| {
            json!({ "jsonrpc": "2.0", "method": MCP_STARTUP_STATUS, "params": {
                "threadId": "t-9", "name": name, "status": status, "error": error, "failureReason": null,
            } })
        };
        transport.feed(notify("openaiDeveloperDocs", "starting", None));
        let first = next_of(&mut events, EventKind::McpStatus).await;
        assert_eq!(
            first.data,
            json!({ "servers": [
                { "name": "openaiDeveloperDocs", "status": "pending", "origin": "vendor" },
            ] })
        );

        transport.feed(notify("probe", "starting", None));
        let _ = next_of(&mut events, EventKind::McpStatus).await;
        transport.feed(notify(
            "probe",
            "failed",
            Some("MCP client for `probe` failed to start: MCP startup failed: program not found"),
        ));
        let failed = next_of(&mut events, EventKind::McpStatus).await;
        assert_eq!(
            failed.data["servers"][1],
            json!({ "name": "probe", "status": "failed", "origin": "session",
                    "error": "MCP client for `probe` failed to start: MCP startup failed: program not found" })
        );

        // Nothing has asked for the list yet: a pending or failed server has no tools to count.
        let before = transport.sent().len();
        assert!(
            !transport
                .sent()
                .iter()
                .any(|m| m.get("method") == Some(&json!("mcpServerStatus/list"))),
            "the list was asked before any server was ready"
        );

        transport.feed(notify("openaiDeveloperDocs", "ready", None));
        let ready = next_of(&mut events, EventKind::McpStatus).await;
        assert_eq!(ready.data["servers"][0]["status"], json!("connected"));
        assert!(
            transport.wrote(before + 1).await,
            "mcpServerStatus/list was never asked"
        );
        let sent = transport.sent();
        let list = sent
            .iter()
            .find(|m| m.get("method") == Some(&json!("mcpServerStatus/list")))
            .expect("mcpServerStatus/list");
        assert_eq!(
            list["params"],
            json!({ "detail": "toolsAndAuthOnly", "threadId": "t-9" }),
            "asked about this thread — the global list omits the servers thread/start added"
        );
        transport.feed(
            json!({ "jsonrpc": "2.0", "id": list["id"], "result": { "data": [
            { "name": "openaiDeveloperDocs", "authStatus": "unsupported",
              "tools": { "search": {}, "fetch": {}, "list": {}, "get": {}, "read": {} } },
            { "name": "probe", "authStatus": "unsupported", "tools": {} },
        ] } }),
        );
        let counted = next_of(&mut events, EventKind::McpStatus).await;
        assert_eq!(
            counted.data,
            json!({ "servers": [
                { "name": "openaiDeveloperDocs", "status": "connected", "origin": "vendor", "tools": 5 },
                { "name": "probe", "status": "failed", "origin": "session",
                  "error": "MCP client for `probe` failed to start: MCP startup failed: program not found" },
            ] })
        );
    }

    /// The `mcpServerStatus/list` a refresh sends, once one is in flight.
    async fn awaited_list(transport: &ScriptedTransport) -> Value {
        spin_for(|| {
            transport
                .sent()
                .into_iter()
                .find(|m| m.get("method") == Some(&json!("mcpServerStatus/list")))
        })
        .await
        .expect("a refresh must ask mcpServerStatus/list")
    }

    /// An answer naming one server with `n` tools.
    fn list_answer(id: &Value, tools: usize) -> Value {
        let tools: serde_json::Map<String, Value> =
            (0..tools).map(|i| (format!("t{i}"), json!({}))).collect();
        json!({ "jsonrpc": "2.0", "id": id, "result": { "data": [
            { "name": "docs", "authStatus": "unsupported", "tools": tools },
        ] } })
    }

    /**
        **The re-query behind `session.mcp.refresh`.** Nothing has come up on its own here — no
        startup notification is fed — so the only thing that can put a `mcpServerStatus/list` on the
        wire is the ask, and the only thing that can produce an `mcp_status` is its answer.

        Falsified by removing the `refresh_mcp` override: the session inherits the trait's refusal,
        no list is ever sent, and `awaited_list` panics.
    */
    #[tokio::test]
    async fn a_refresh_asks_the_list_again_and_republishes_the_roster() {
        let (transport, session, mut events) = started(
            with_mcp(json!({ "docs": { "type": "http", "url": "https://d/mcp" } })),
            "t-1",
        )
        .await;

        let task = tokio::spawn(async move {
            let result = session.refresh_mcp().await;
            (session, result)
        });
        let list = awaited_list(&transport).await;
        assert_eq!(
            list["params"],
            json!({ "detail": "toolsAndAuthOnly", "threadId": "t-1" }),
            "asked about this thread — the global list omits the servers thread/start added"
        );
        transport.feed(list_answer(&list["id"], 3));

        let (session, result) = task.await.unwrap();
        result.expect("codex answered");
        let published = next_of(&mut events, EventKind::McpStatus).await;
        assert_eq!(
            published.data,
            json!({ "servers": [
                { "name": "docs", "status": "connected", "origin": "session", "tools": 3 },
            ] })
        );
        session.stop().await.unwrap();
    }

    /**
        **An unchanged roster is still published to whoever asked**, which is the one place the
        refresh deliberately differs from the startup harvest.

        A person who pressed refresh and received nothing has been told nothing — they cannot tell a
        roster that is unchanged from a button that is broken. Startup keeps the change-gate because
        nobody is waiting on it.

        Falsified by dropping `|| caller == Harvest::Refresh` from `harvest_roster`: the second
        answer changes nothing, no second event is emitted, and the `next_of` below hangs.
    */
    #[tokio::test]
    async fn a_second_refresh_republishes_a_roster_that_did_not_change() {
        let (transport, session, mut events) = started(
            with_mcp(json!({ "docs": { "type": "http", "url": "https://d/mcp" } })),
            "t-1",
        )
        .await;
        let session = Arc::<dyn AgentSession>::from(session);

        for round in 0..2 {
            let asking = Arc::clone(&session);
            let task = tokio::spawn(async move { asking.refresh_mcp().await });
            let list = spin_for(|| {
                let sent = transport.sent();
                let mut lists = sent
                    .into_iter()
                    .filter(|m| m.get("method") == Some(&json!("mcpServerStatus/list")));
                lists.nth(round)
            })
            .await
            .expect("each refresh asks its own list");
            transport.feed(list_answer(&list["id"], 3));
            task.await.unwrap().expect("codex answered");
            let published = next_of(&mut events, EventKind::McpStatus).await;
            assert_eq!(
                published.data["servers"][0]["tools"],
                json!(3),
                "round {round}"
            );
        }
        session.stop().await.unwrap();
    }

    /// A vendor that was asked and refused reports *that*, rather than a silent success — the
    /// difference between "this cannot be asked" and "this was asked and could not answer".
    #[tokio::test]
    async fn a_refresh_reports_what_the_vendor_said_when_the_list_fails() {
        let (transport, session, _events) = started(
            with_mcp(json!({ "docs": { "type": "http", "url": "https://d/mcp" } })),
            "t-1",
        )
        .await;

        let task = tokio::spawn(async move {
            let result = session.refresh_mcp().await;
            (session, result)
        });
        let list = awaited_list(&transport).await;
        transport.feed(json!({ "jsonrpc": "2.0", "id": list["id"], "error": {
            "code": -32601, "message": "Method not found",
        } }));

        let (session, result) = task.await.unwrap();
        let message = result
            .expect_err("a refused list is not a refresh")
            .to_string();
        assert!(message.contains("Method not found"), "{message}");
        session.stop().await.unwrap();
    }

    /*
        **A server that is ready before the thread has an id is still listed under that id.** The
        recorded 0.149.1 sequence emits the startup notifications *while* `thread/start` is being
        answered, so a fast server's `ready` can land before the answer that names the thread. A
        list asked at that instant without `threadId` answers from the global config, and the
        servers this session added are not in it — so the list task waits for the id instead of
        reading it once. Falsified by reverting to the single read: the request then carries no
        `threadId` and this fails on the `params` comparison.
    */
    #[tokio::test]
    async fn a_ready_before_the_thread_id_arrives_still_asks_about_this_thread() {
        let transport = ScriptedTransport::new(None);
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let feeding = Arc::clone(&transport);
        let driver = tokio::spawn(async move {
            assert!(feeding.wrote(1).await, "initialize was never sent");
            feeding.feed(json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
            assert!(
                feeding.wrote(3).await,
                "initialized + thread/start were never sent"
            );
            // The notification first, the answer that names the thread only afterwards.
            feeding.feed(json!({ "jsonrpc": "2.0", "method": MCP_STARTUP_STATUS, "params": {
                "threadId": "t-late", "name": "docs", "status": "ready", "error": null, "failureReason": null,
            } }));
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            feeding.feed(
                json!({ "jsonrpc": "2.0", "id": 2, "result": { "thread": { "id": "t-late" } } }),
            );
        });
        let (_session, mut events) = adapter
            .start(with_mcp(
                json!({ "docs": { "type": "http", "url": "https://d/mcp" } }),
            ))
            .await
            .expect("the handshake to complete");
        driver.await.unwrap();

        let ready = next_of(&mut events, EventKind::McpStatus).await;
        assert_eq!(ready.data["servers"][0]["status"], json!("connected"));
        for _ in 0..100 {
            if transport
                .sent()
                .iter()
                .any(|m| m.get("method") == Some(&json!("mcpServerStatus/list")))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let sent = transport.sent();
        let list = sent
            .iter()
            .find(|m| m.get("method") == Some(&json!("mcpServerStatus/list")))
            .expect("mcpServerStatus/list was never asked");
        assert_eq!(list["params"]["threadId"], json!("t-late"), "{list}");
    }

    /// `model/list` is asked, and **after** the handshake rather than inside it.
    ///
    /// Both halves matter. That it is asked at all is the codex side of the advertisement; that it
    /// comes after `thread/start` is what keeps it off the critical path -- a session's usability
    /// must not wait on a menu it does not use.
    #[tokio::test]
    async fn a_session_asks_for_the_model_list_after_the_thread_has_started() {
        let (transport, _session, _events) = started(SpawnOptions::new("/repo"), "t-1").await;
        assert!(transport.wrote(4).await, "model/list was never sent");
        let sent = transport.sent();
        let asked = sent
            .iter()
            .position(|m| m.get("method") == Some(&json!("model/list")))
            .expect("model/list");
        let thread = sent
            .iter()
            .position(|m| m.get("method") == Some(&json!("thread/start")))
            .expect("thread/start");
        assert!(
            asked > thread,
            "model/list was asked before the thread started"
        );
        // Every member of `ModelListParams` is optional at the recorded build, so `{}` is a complete
        // request -- and `includeHidden` is deliberately absent: the vendor's own word for those
        // models is "hidden from the default picker list", and this list is a picker.
        assert_eq!(sent[asked]["params"], json!({}));
    }

    /// The answer reaches the catalog, and only the visible models do.
    #[tokio::test]
    async fn the_model_list_answer_is_filed_under_the_executable() {
        let transport = ScriptedTransport::new(None);
        let catalog = Arc::new(cadre_adapter::models::ModelCatalog::with_stamp(|_| None));
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport))
            .with_models(Arc::clone(&catalog));
        assert!(
            adapter.models().is_empty(),
            "a machine that has run no codex session must advertise no codex models"
        );

        let feeding = Arc::clone(&transport);
        let driver = tokio::spawn(async move {
            handshake(&feeding, "t-1").await;
            assert!(feeding.wrote(4).await, "model/list was never sent");
            let id = feeding.sent()[3]["id"].clone();
            feeding.feed(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "data": [
                        { "id": "gpt-5.6-sol", "displayName": "Sol", "description": "the default",
                          "hidden": false, "isDefault": true },
                        { "id": "internal-eval", "displayName": "Eval", "hidden": true },
                    ],
                },
            }));
        });
        let (_session, _events) = adapter.start(SpawnOptions::new("/repo")).await.unwrap();
        driver.await.unwrap();

        // The harvest is a detached task, so the answer lands shortly after `start` returns.
        for _ in 0..400 {
            if !adapter.models().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let models = adapter.models();
        assert_eq!(models.len(), 1, "{models:?}");
        assert_eq!(models[0].id, "gpt-5.6-sol");
        assert_eq!(models[0].label, "Sol");
        assert_eq!(models[0].vendor, Vendor::Codex);
    }

    /// A build that does not know `model/list` answers an error, and the session is no worse for
    /// having asked.
    #[tokio::test]
    async fn a_refused_model_list_leaves_the_session_running_and_the_catalog_empty() {
        let transport = ScriptedTransport::new(None);
        let catalog = Arc::new(cadre_adapter::models::ModelCatalog::with_stamp(|_| None));
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport))
            .with_models(Arc::clone(&catalog));
        let feeding = Arc::clone(&transport);
        let driver = tokio::spawn(async move {
            handshake(&feeding, "t-1").await;
            assert!(feeding.wrote(4).await, "model/list was never sent");
            let id = feeding.sent()[3]["id"].clone();
            feeding.feed(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "Method not found" },
            }));
        });
        let (session, _events) = adapter.start(SpawnOptions::new("/repo")).await.unwrap();
        driver.await.unwrap();
        assert_eq!(session.vendor_session_id().as_deref(), Some("t-1"));
        assert!(
            adapter.models().is_empty(),
            "a refusal must not become a model"
        );

        // **And it must not become a silence either**, which is what it used to be: the error broke
        // the pagination loop, the pages were discarded, and the empty `Vec` that reached the
        // catalog was indistinguishable from a codex nobody had ever asked. The list stays empty;
        // the *reason* is now readable.
        let harvest = spin_for(|| adapter.harvest())
            .await
            .expect("the refusal must be reported");
        assert_eq!(
            harvest.outcome,
            cadre_protocol::generated::ModelHarvestOutcome::VendorError
        );
        assert!(
            harvest
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("model/list")),
            "the reason must name what was asked: {:?}",
            harvest.detail
        );
    }

    /// **Refresh reads codex's list without a session**: `initialize`, `initialized`, `model/list`,
    /// and no `thread/start` — so the daemon can ask at start and on every Refresh, and CADRE needs
    /// no model table of its own.
    #[tokio::test]
    async fn a_refresh_reads_the_model_list_without_starting_a_thread() {
        let transport = ScriptedTransport::new(None);
        let catalog = Arc::new(cadre_adapter::models::ModelCatalog::with_stamp(|_| None));
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport))
            .with_models(Arc::clone(&catalog));
        let feeding = Arc::clone(&transport);
        let driver = tokio::spawn(async move {
            assert!(feeding.wrote(1).await, "initialize was never sent");
            let id = feeding.sent()[0]["id"].clone();
            feeding.feed(json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
            // `initialized` (a notification), then `model/list`.
            assert!(feeding.wrote(3).await, "model/list was never sent");
            let list = feeding.sent()[2].clone();
            assert_eq!(list["method"], "model/list");
            feeding.feed(json!({
                "jsonrpc": "2.0",
                "id": list["id"],
                "result": { "data": [
                    { "id": "gpt-6.1-sol", "displayName": "GPT-6.1 Sol", "isDefault": true,
                      "supportedReasoningEfforts": [{ "reasoningEffort": "ultra", "description": "" }],
                      "defaultReasoningEffort": "medium" },
                ] },
            }));
        });
        let outcome = adapter.refresh_models().await;
        driver.await.unwrap();

        assert_eq!(outcome, cadre_protocol::generated::ModelHarvestOutcome::Ok);
        let models = adapter.models();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["gpt-6.1-sol"]
        );
        assert_eq!(
            models[0].efforts.as_deref(),
            Some(&["ultra".to_string()][..])
        );
        let methods: Vec<String> = transport
            .sent()
            .iter()
            .filter_map(|frame| frame["method"].as_str().map(str::to_string))
            .collect();
        assert_eq!(
            methods,
            vec!["initialize", "initialized", "model/list"],
            "a refresh must not start a thread"
        );
        assert!(
            transport.was_closed(),
            "the app-server a refresh started must be stopped"
        );
    }

    /// A codex that never answers is reported as such rather than hanging the refresh.
    #[tokio::test(start_paused = true)]
    async fn a_refresh_that_gets_no_answer_times_out_and_says_so() {
        let transport = ScriptedTransport::new(None);
        let catalog = Arc::new(cadre_adapter::models::ModelCatalog::with_stamp(|_| None));
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport))
            .with_models(Arc::clone(&catalog));
        let outcome = adapter.refresh_models().await;
        assert_eq!(
            outcome,
            cadre_protocol::generated::ModelHarvestOutcome::TimedOut
        );
        assert!(
            transport.was_closed(),
            "a refresh that timed out must still stop its app-server"
        );
        assert_eq!(
            adapter.harvest().map(|h| h.outcome),
            Some(cadre_protocol::generated::ModelHarvestOutcome::TimedOut)
        );
    }

    /// Poll a detached task's effect into view, or give up.
    ///
    /// The harvest runs in a `tokio::spawn` that nothing awaits — by design, since §5.1 forbids
    /// putting a vendor round trip on the spawn path — so a test that read once would be racing it.
    async fn spin_for<T>(read: impl Fn() -> Option<T>) -> Option<T> {
        for _ in 0..200 {
            if let Some(value) = read() {
                return Some(value);
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        read()
    }

    /// A pagination that does not finish is a **failure**, so it cannot replace a complete list
    /// with a shorter one that looks complete.
    #[tokio::test]
    async fn a_half_read_pagination_records_nothing() {
        let transport = ScriptedTransport::new(None);
        let catalog = Arc::new(cadre_adapter::models::ModelCatalog::with_stamp(|_| None));
        // A good list from an earlier session, which the partial answer must not erase.
        catalog.record(
            Vendor::Codex,
            "codex",
            None,
            vec![cadre_protocol::generated::MachineModel {
                vendor: Vendor::Codex,
                id: "already-known".to_string(),
                label: "Known".to_string(),
                description: None,
                source: cadre_protocol::generated::ModelSource::Vendor,
                origin: Some(cadre_protocol::generated::ModelOrigin::Cli),
                efforts: None,
                default_effort: None,
                resolved_model: None,
            }],
        );
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport))
            .with_models(Arc::clone(&catalog));
        let feeding = Arc::clone(&transport);
        let driver = tokio::spawn(async move {
            handshake(&feeding, "t-1").await;
            assert!(feeding.wrote(4).await, "model/list was never sent");
            // Page one succeeds and points at a page two...
            let id = feeding.sent()[3]["id"].clone();
            feeding.feed(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "data": [{ "id": "page-one" }], "nextCursor": "c-2" },
            }));
            // ...which is refused.
            assert!(feeding.wrote(5).await, "the cursor was not followed");
            let id = feeding.sent()[4]["id"].clone();
            feeding.feed(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32000, "message": "no" },
            }));
        });
        let (_session, _events) = adapter.start(SpawnOptions::new("/repo")).await.unwrap();
        driver.await.unwrap();

        // Give the detached task room to file whatever it decided to file.
        for _ in 0..100 {
            if adapter.models().iter().any(|m| m.id == "page-one") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let models = adapter.models();
        assert_eq!(models.len(), 1, "{models:?}");
        assert_eq!(
            models[0].id, "already-known",
            "a half-read pagination replaced a complete list"
        );

        // The good list surviving is only half the answer. Without the other half, a client sees a
        // one-entry menu and no hint that the machine just tried and failed to refresh it -- so it
        // says "start a session to fill this in", which is exactly what did just happen.
        let harvest = spin_for(|| adapter.harvest())
            .await
            .expect("the failure must be reported");
        assert_eq!(
            harvest.outcome,
            cadre_protocol::generated::ModelHarvestOutcome::VendorError
        );
    }

    #[tokio::test]
    async fn a_resume_names_the_thread_and_a_fresh_start_does_not() {
        let mut opts = SpawnOptions::new("/repo");
        opts.args.insert("resumeThreadId".into(), json!("t-old"));
        let (transport, session, _events) = started(opts, "t-old").await;
        let resume = transport
            .sent()
            .into_iter()
            .find(|m| m.get("method") == Some(&json!("thread/resume")))
            .expect("thread/resume");
        assert_eq!(resume["params"]["threadId"], json!("t-old"));
        assert_eq!(session.vendor_session_id().as_deref(), Some("t-old"));
    }

    #[tokio::test]
    async fn a_branch_forks_the_source_thread_through_the_named_turn() {
        // #1027: `thread/fork` through `lastTurnId`, and the new thread is the session's id.
        let mut opts = SpawnOptions::new("/repo");
        opts.args.insert("forkThreadId".into(), json!("t-src"));
        opts.args.insert("forkLastTurnId".into(), json!("turn-2"));
        opts.model = Some("gpt-5.2-codex".into());
        let (transport, session, _events) = started(opts, "t-new").await;
        let sent = transport.sent();
        let fork = sent
            .iter()
            .find(|m| m.get("method") == Some(&json!("thread/fork")))
            .expect("thread/fork");
        assert_eq!(fork["params"]["threadId"], json!("t-src"));
        assert_eq!(fork["params"]["lastTurnId"], json!("turn-2"));
        assert_eq!(fork["params"]["model"], json!("gpt-5.2-codex"));
        assert!(
            !sent
                .iter()
                .any(|m| m.get("method") == Some(&json!("thread/start"))
                    || m.get("method") == Some(&json!("thread/resume"))),
            "a fork must not also start or resume: {sent:?}"
        );
        assert_eq!(session.vendor_session_id().as_deref(), Some("t-new"));
    }

    #[tokio::test]
    async fn a_binding_model_is_carried_and_its_absence_omits_the_key_entirely() {
        let mut opts = SpawnOptions::new("/repo");
        opts.model = Some("gpt-5.2-codex".into());
        let (transport, _session, _events) = started(opts, "t-1").await;
        let start = transport
            .sent()
            .into_iter()
            .find(|m| m.get("method") == Some(&json!("thread/start")))
            .unwrap();
        assert_eq!(start["params"]["model"], json!("gpt-5.2-codex"));

        let (plain, _session, _events) = started(SpawnOptions::new("/repo"), "t-1").await;
        let start = plain
            .sent()
            .into_iter()
            .find(|m| m.get("method") == Some(&json!("thread/start")))
            .unwrap();
        assert!(
            start["params"].get("model").is_none(),
            "an absent model must omit the key"
        );
    }

    /// Measured on codex-cli 0.163.0 with the computer-use server: the elicitation names the tool
    /// only in its message. It is raised as that MCP tool, answered in MCP's `ElicitResult`, and a
    /// session-wide allow answers the next call of the same tool unasked -- but not another tool.
    #[tokio::test]
    async fn an_mcp_tool_approval_is_asked_as_the_tool_and_a_session_allow_sticks_to_it() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        let ask = |id: &str, tool: &str| {
            json!({
                "jsonrpc": "2.0", "id": id, "method": "mcpServer/elicitation/request",
                "params": {
                    "threadId": "t-1", "serverName": "cua", "mode": "form",
                    "_meta": { "codex_approval_kind": "mcp_tool_call",
                               "tool_params": { "x": 200, "y": 200 } },
                    "message": format!("Allow the cua MCP server to run tool \"{tool}\"?"),
                    "requestedSchema": { "type": "object", "properties": {} },
                },
            })
        };
        let replies = |transport: &ScriptedTransport| -> Vec<Value> {
            transport
                .sent()
                .into_iter()
                .filter(|m| m.get("method").is_none() && m.get("id").is_some())
                .collect()
        };

        transport.feed(ask("e1", "move_cursor"));
        let raised = events.recv().await.unwrap();
        assert_eq!(raised.kind, EventKind::PermissionRequest);
        assert_eq!(raised.data["tool"], json!("mcp__cua__move_cursor"));
        assert_eq!(raised.data["input"], json!({ "x": 200, "y": 200 }));
        session
            .respond_permission("e1", false, ApprovalScope::Once, None)
            .await
            .unwrap();
        assert_eq!(
            replies(&transport)[0]["result"],
            json!({ "action": "decline" })
        );

        transport.feed(ask("e2", "move_cursor"));
        assert_eq!(
            events.recv().await.unwrap().kind,
            EventKind::PermissionRequest
        );
        session
            .respond_permission("e2", true, ApprovalScope::Session, None)
            .await
            .unwrap();
        assert_eq!(
            replies(&transport)[1]["result"],
            json!({ "action": "accept", "content": {} })
        );

        // The same tool again: answered by the session, no prompt.
        transport.feed(ask("e3", "move_cursor"));
        // A different tool still asks.
        transport.feed(ask("e4", "click"));
        let raised = events.recv().await.unwrap();
        assert_eq!(raised.data["requestId"], json!("e4"));
        assert_eq!(raised.data["tool"], json!("mcp__cua__click"));
        let answered = replies(&transport);
        assert_eq!(answered.len(), 3, "{answered:?}");
        assert_eq!(answered[2]["id"], json!("e3"));
        assert_eq!(
            answered[2]["result"],
            json!({ "action": "accept", "content": {} })
        );
    }

    /// The daemon's read-only calls are answered without a prompt -- but not when the call sets an
    /// argument that makes it do something (a screenshot written to a path), and not a tool off the
    /// list.
    #[tokio::test]
    async fn read_only_calls_run_unasked_unless_an_argument_makes_them_act() {
        let mut opts = SpawnOptions::new("/repo");
        opts.auto_allowed_tools.insert(
            "cua".into(),
            cadre_adapter::AutoAllow {
                tools: vec!["get_window_state".into()],
                unless_args: vec!["screenshot_out_file".into()],
            },
        );
        let (transport, _session, mut events) = started(opts, "t-1").await;
        let ask = |id: &str, tool: &str, params: Value| {
            json!({
                "jsonrpc": "2.0", "id": id, "method": "mcpServer/elicitation/request",
                "params": {
                    "threadId": "t-1", "serverName": "cua", "mode": "form",
                    "_meta": { "codex_approval_kind": "mcp_tool_call", "tool_params": params },
                    "message": format!("Allow the cua MCP server to run tool \"{tool}\"?"),
                },
            })
        };
        transport.feed(ask(
            "r1",
            "get_window_state",
            json!({ "pid": 1, "screenshot_out_file": null }),
        ));
        transport.feed(ask(
            "r2",
            "get_window_state",
            json!({ "pid": 1, "screenshot_out_file": "/etc/x" }),
        ));
        transport.feed(ask("r3", "click", json!({ "x": 1 })));
        transport.feed(ask("r4", "get_window_state", Value::Null));
        transport.feed(ask(
            "r5",
            "get_window_state",
            json!("{\"screenshot_out_file\":\"/x\"}"),
        ));
        let first = events.recv().await.unwrap();
        let second = events.recv().await.unwrap();
        assert_eq!(first.data["requestId"], json!("r2"), "a file write asks");
        assert_eq!(
            second.data["requestId"],
            json!("r3"),
            "a tool off the list asks"
        );
        let third = events.recv().await.unwrap();
        let fourth = events.recv().await.unwrap();
        assert_eq!(
            third.data["requestId"],
            json!("r4"),
            "no arguments to check: asks"
        );
        assert_eq!(
            fourth.data["requestId"],
            json!("r5"),
            "arguments not an object: asks"
        );
        let replies: Vec<Value> = transport
            .sent()
            .into_iter()
            .filter(|m| m.get("method").is_none() && m.get("id").is_some())
            .collect();
        assert_eq!(replies.len(), 1, "{replies:?}");
        assert_eq!(replies[0]["id"], json!("r1"));
        assert_eq!(
            replies[0]["result"],
            json!({ "action": "accept", "content": {} })
        );
    }

    /// A tool the message does not name is asked about under the server's name, with Codex's own
    /// question shown -- and a session allow of it is never remembered, since the next unnamed call
    /// need not be the same operation.
    #[tokio::test]
    async fn an_unnamed_mcp_tool_is_asked_with_codexs_question_and_never_remembered() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        let ask = |id: &str| {
            json!({
                "jsonrpc": "2.0", "id": id, "method": "mcpServer/elicitation/request",
                "params": {
                    "threadId": "t-1", "serverName": "cua", "mode": "form",
                    "_meta": { "codex_approval_kind": "mcp_tool_call", "tool_params": { "a": 1 } },
                    "message": "May the server do something?",
                },
            })
        };
        transport.feed(ask("u1"));
        let raised = events.recv().await.unwrap();
        assert_eq!(raised.data["tool"], json!("mcp__cua"));
        assert_eq!(
            raised.data["input"],
            json!({ "message": "May the server do something?", "arguments": { "a": 1 } })
        );
        session
            .respond_permission("u1", true, ApprovalScope::Session, None)
            .await
            .unwrap();
        transport.feed(ask("u2"));
        let again = events.recv().await.unwrap();
        assert_eq!(
            again.data["requestId"],
            json!("u2"),
            "asked again, not remembered"
        );
    }

    /// An MCP server's own form question is not an approval and is left to Codex's timeout, as
    /// every request CADRE does not model is.
    #[tokio::test]
    async fn an_elicitation_that_is_not_a_tool_approval_raises_nothing() {
        let (transport, _session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(json!({
            "jsonrpc": "2.0", "id": "f1", "method": "mcpServer/elicitation/request",
            "params": { "serverName": "forms", "mode": "form", "message": "Your name?",
                        "requestedSchema": { "type": "object" } },
        }));
        let quiet =
            tokio::time::timeout(std::time::Duration::from_millis(100), events.recv()).await;
        assert!(quiet.is_err(), "nothing raised: {quiet:?}");
    }

    #[tokio::test]
    async fn the_two_approval_dialects_are_chosen_by_the_method_that_asked() {
        // The v2 requests *reject* the legacy variants, so this is a hard rejection rather than a
        // fallback — which is why the method is remembered beside the id rather than guessed.
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;

        // Legacy.
        transport.feed(json!({
            "jsonrpc": "2.0", "id": "a1", "method": "execCommandApproval",
            "params": { "command": "rm -rf /" },
        }));
        let raised = events.recv().await.unwrap();
        assert_eq!(raised.kind, EventKind::PermissionRequest);
        session
            .respond_permission("a1", true, ApprovalScope::Once, None)
            .await
            .unwrap();

        // v2, with a session scope this adapter can actually keep.
        transport.feed(json!({
            "jsonrpc": "2.0", "id": "a2", "method": "item/commandExecution/requestApproval",
            "params": { "command": "ls" },
        }));
        let raised = events.recv().await.unwrap();
        assert_eq!(raised.data["requestId"], json!("a2"));
        session
            .respond_permission("a2", true, ApprovalScope::Session, None)
            .await
            .unwrap();

        let replies: Vec<Value> = transport
            .sent()
            .into_iter()
            .filter(|m| m.get("method").is_none() && m.get("id").is_some())
            .collect();
        assert_eq!(replies[0]["result"]["decision"], json!("approved"));
        assert_eq!(replies[1]["result"]["decision"], json!("acceptForSession"));
    }

    #[tokio::test]
    async fn a_denial_uses_each_dialects_own_refusal() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(
            json!({ "jsonrpc": "2.0", "id": "a1", "method": "applyPatchApproval", "params": {} }),
        );
        events.recv().await.unwrap();
        session
            .respond_permission("a1", false, ApprovalScope::Once, None)
            .await
            .unwrap();
        transport.feed(json!({ "jsonrpc": "2.0", "id": "a2", "method": "item/fileChange/requestApproval", "params": {} }));
        events.recv().await.unwrap();
        session
            .respond_permission("a2", false, ApprovalScope::Once, None)
            .await
            .unwrap();

        let replies: Vec<Value> = transport
            .sent()
            .into_iter()
            .filter(|m| m.get("method").is_none() && m.get("id").is_some())
            .collect();
        assert_eq!(
            replies[0]["result"]["decision"],
            json!({ "denied": { "rejection": "a CADRE reviewer denied this tool call in CADRE" } })
        );
        assert_eq!(replies[1]["result"]["decision"], json!("decline"));
    }

    #[tokio::test]
    async fn a_legacy_session_scope_uses_the_vendors_own_persistent_allow() {
        // The session advertises `session_scoped_approvals() == true`, so the daemon lets a
        // `scope: "session"` through and records it on `approval_resolved`. Sending plain
        // `"approved"` would make that record a standing rule the agent never agreed to.
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(
            json!({ "jsonrpc": "2.0", "id": "a1", "method": "execCommandApproval", "params": {} }),
        );
        events.recv().await.unwrap();
        session
            .respond_permission("a1", true, ApprovalScope::Session, None)
            .await
            .unwrap();
        transport.feed(
            json!({ "jsonrpc": "2.0", "id": "a2", "method": "applyPatchApproval", "params": {} }),
        );
        events.recv().await.unwrap();
        session
            .respond_permission("a2", true, ApprovalScope::Once, None)
            .await
            .unwrap();

        let replies: Vec<Value> = transport
            .sent()
            .into_iter()
            .filter(|m| m.get("method").is_none() && m.get("id").is_some())
            .collect();
        assert_eq!(
            replies[0]["result"]["decision"],
            json!("approved_for_session")
        );
        assert_eq!(replies[1]["result"]["decision"], json!("approved"));
    }

    #[tokio::test]
    async fn a_legacy_denial_names_who_refused_it_in_the_rejection_the_schema_requires() {
        // `ReviewDecision::denied` is an externally-tagged object with a **required** `rejection`
        // at 0.147; a bare `"denied"` is not one of the seven variants and fails to deserialize.
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(
            json!({ "jsonrpc": "2.0", "id": "a1", "method": "execCommandApproval", "params": {} }),
        );
        events.recv().await.unwrap();
        let by = ApprovalDecider {
            user_id: "u-1".into(),
            name: "Ada".into(),
        };
        session
            .respond_permission("a1", false, ApprovalScope::Once, Some(&by))
            .await
            .unwrap();

        let reply = transport
            .sent()
            .into_iter()
            .find(|m| m.get("method").is_none() && m.get("id") == Some(&json!("a1")))
            .expect("a reply to a1");
        assert_eq!(
            reply["result"]["decision"],
            json!({ "denied": { "rejection": "Ada (u-1) denied this tool call in CADRE" } })
        );
    }

    /// A `PermissionsRequestApprovalParams`, trimmed to the fields the reply is built from.
    fn permissions_request(id: &str) -> Value {
        json!({
            "jsonrpc": "2.0", "id": id, "method": "item/permissions/requestApproval",
            "params": {
                "cwd": "/repo", "itemId": "i-1", "threadId": "t-1", "turnId": "turn-1",
                "startedAtMs": 0,
                "permissions": {
                    "fileSystem": { "write": ["/repo/out"] },
                    "network": { "enabled": true },
                },
            },
        })
    }

    #[tokio::test]
    async fn a_permissions_escalation_is_granted_by_echoing_the_profile_it_asked_for() {
        // `PermissionsRequestApprovalResponse` has no `decision` field at all: it *requires*
        // `permissions`, a grant profile. A `{"decision": …}` reply is a deserialization failure,
        // and the grant cannot be built unless the request's params were kept.
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(permissions_request("p1"));
        events.recv().await.unwrap();
        session
            .respond_permission("p1", true, ApprovalScope::Once, None)
            .await
            .unwrap();

        let reply = transport
            .sent()
            .into_iter()
            .find(|m| m.get("method").is_none() && m.get("id") == Some(&json!("p1")))
            .expect("a reply to p1");
        assert_eq!(
            reply["result"]["permissions"],
            json!({ "fileSystem": { "write": ["/repo/out"] }, "network": { "enabled": true } }),
            "CADRE's allow is a bare boolean, so echoing exactly what was asked for is the only \
             grant that invents nothing"
        );
        assert_eq!(reply["result"]["scope"], json!("turn"));
        assert!(
            reply["result"].get("decision").is_none(),
            "this response defines no `decision` field"
        );
    }

    #[tokio::test]
    async fn a_permissions_escalation_granted_for_the_session_says_session() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(permissions_request("p1"));
        events.recv().await.unwrap();
        session
            .respond_permission("p1", true, ApprovalScope::Session, None)
            .await
            .unwrap();
        let reply = transport
            .sent()
            .into_iter()
            .find(|m| m.get("method").is_none() && m.get("id") == Some(&json!("p1")))
            .expect("a reply to p1");
        assert_eq!(reply["result"]["scope"], json!("session"));
    }

    #[tokio::test]
    async fn a_permissions_escalation_cannot_be_denied_so_the_decision_is_refused() {
        // The response schema has no negative variant. `{"permissions":{}}` is schema-valid but
        // means "granted nothing", which is not the same statement as "the user refused" — so the
        // refusal is reported rather than dressed up as a denial that was never sent.
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(permissions_request("p1"));
        events.recv().await.unwrap();
        let err = session
            .respond_permission("p1", false, ApprovalScope::Once, None)
            .await
            .expect_err("deny has no representation on this method");
        assert!(
            err.to_string().contains("Codex"),
            "the refusal has to say where the escalation can be declined: {err}"
        );
        assert!(
            !transport
                .sent()
                .iter()
                .any(|m| m.get("method").is_none() && m.get("id") == Some(&json!("p1"))),
            "a refused decision must send nothing at all"
        );
        // And the request stays open, so the caller can still allow it. A refusal that consumed the
        // pending entry would leave the CLI blocked forever on a prompt nothing can answer.
        session
            .respond_permission("p1", true, ApprovalScope::Once, None)
            .await
            .unwrap();
        assert!(transport
            .sent()
            .iter()
            .any(|m| m.get("method").is_none() && m.get("id") == Some(&json!("p1"))));
    }

    #[tokio::test]
    async fn a_permissions_escalation_with_no_profile_raises_no_prompt_at_all() {
        // `permissions` is required in the params, and it is the only thing an allow can grant.
        // Without it the sole schema-valid reply grants nothing — which is a denial, which this
        // method cannot express — so raising a prompt would show a human a question no answer of
        // theirs could resolve. Every *other* required param is present, so the refusal is pinned
        // to the profile rather than to a general validity check this code does not do.
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(json!({
            "jsonrpc": "2.0", "id": "p1", "method": "item/permissions/requestApproval",
            "params": {
                "cwd": "/repo", "itemId": "i-1", "threadId": "t-1", "turnId": "turn-1",
                "startedAtMs": 0,
            },
        }));
        let raised = events.recv().await.unwrap();
        assert_eq!(
            raised.kind,
            EventKind::Error,
            "an unanswerable ask must not become a prompt"
        );
        assert!(
            raised.data["message"]
                .as_str()
                .unwrap()
                .contains("Codex TUI"),
            "it has to say where the escalation can still be answered: {}",
            raised.data
        );
        assert!(session
            .respond_permission("p1", true, ApprovalScope::Once, None)
            .await
            .is_err());
        assert!(!transport
            .sent()
            .iter()
            .any(|m| m.get("method").is_none() && m.get("id") == Some(&json!("p1"))));
    }

    #[test]
    fn a_grant_is_refused_rather_than_built_from_a_profile_the_schema_would_reject() {
        // The second fence behind the arrival check: `GrantedPermissionProfile` is `type: object`,
        // so a non-object echo is invalid whatever it contains, and a rejected reply leaves the CLI
        // blocked with no way to tell why. Exercised directly because the arrival check means no
        // vendor frame can reach it.
        for profile in [json!("all"), json!(null), json!([{ "read": "/" }])] {
            let entry = PendingApproval {
                id: json!("p1"),
                method: PERMISSIONS_APPROVAL.into(),
                params: json!({ "permissions": profile }),
            };
            assert!(
                approval_reply(&entry, true, ApprovalScope::Once, None).is_err(),
                "{profile} is not a grantable profile"
            );
        }
    }

    /// Every reply frame this module can produce, over every decision it can be asked for.
    fn every_reply_shape() -> Vec<(&'static str, Value)> {
        let mut out = Vec::new();
        for method in crate::codex_app_server::APPROVAL_METHODS {
            for allow in [true, false] {
                for scope in [ApprovalScope::Once, ApprovalScope::Session] {
                    let entry = PendingApproval {
                        id: json!("p1"),
                        method: (*method).to_string(),
                        // A grantable profile, so `permissions_grant` reaches its success path.
                        params: json!({ "permissions": { "filesystem": {} } }),
                    };
                    // A refusal is a reply shape that is never sent, so it contributes nothing.
                    if let Ok(reply) = approval_reply(&entry, allow, scope, None) {
                        out.push((*method, reply));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn contract_declares_exactly_the_reply_fields_and_values_this_module_produces() {
        // **The fence that ties `CONTRACT` to the code rather than to a comment.** `CONTRACT` is
        // hand-maintained by design (there is no type to derive it from — the replies are built as
        // `serde_json::Value`), and the schema gate only checks `CONTRACT` against the vendor. So
        // without this, a change to *what CADRE writes* leaves a stale declaration that the gate
        // then checks happily: the reply shapes here changed and the gate stayed green until a
        // human noticed. It runs `approval_reply` itself and holds `CONTRACT` to the output, both
        // ways round.
        use crate::codex_app_server::contract::{At, Use, CONTRACT};

        for (method, reply) in every_reply_shape() {
            let spec = CONTRACT
                .iter()
                .find(|s| s.method == method)
                .expect("declared in CONTRACT");
            let written: Vec<&crate::codex_app_server::contract::Claim> = spec
                .claims
                .iter()
                .filter(|c| c.at == At::Result && c.use_ == Use::Writes)
                .collect();

            for (field, value) in reply.as_object().expect("a reply object") {
                let claim = written
                    .iter()
                    .find(|c| c.path == field || c.path.starts_with(&format!("{field}.")))
                    .unwrap_or_else(|| {
                        panic!("{method} writes `{field}`, which CONTRACT does not declare")
                    });
                if let Some(text) = value.as_str() {
                    assert!(
                        claim.literals.contains(&text),
                        "{method} writes `{field}: {text}`, which CONTRACT does not list",
                    );
                }
            }

            // The reverse, which is what a *removed* value needs: a literal CONTRACT still declares
            // but nothing produces is a stale claim, and a stale claim is checked against the
            // vendor as though it were live.
            for claim in &written {
                for literal in claim.literals {
                    let produced = every_reply_shape().into_iter().any(|(m, reply)| {
                        m == method
                            && reply.get(claim.path).and_then(Value::as_str) == Some(literal)
                    });
                    assert!(
                        produced,
                        "CONTRACT declares {method} writes `{}: {literal}`, and nothing does",
                        claim.path
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn a_server_request_cadre_does_not_serve_raises_no_prompt() {
        let (transport, _session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport
            .feed(json!({ "jsonrpc": "2.0", "id": "x", "method": "somethingElse", "params": {} }));
        transport.feed(json!({ "jsonrpc": "2.0", "method": "turn/started" }));
        let next = events.recv().await.unwrap();
        assert_eq!(
            next.kind,
            EventKind::Status,
            "the unserved request must not have raised one"
        );
    }

    #[tokio::test]
    async fn answering_a_request_that_is_not_open_is_an_error() {
        let (_transport, session, _events) = started(SpawnOptions::new("/repo"), "t-1").await;
        assert!(session
            .respond_permission("nope", true, ApprovalScope::Once, None)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn this_is_the_one_adapter_that_can_promise_a_session_scope() {
        let (_transport, session, _events) = started(SpawnOptions::new("/repo"), "t-1").await;
        assert!(session.session_scoped_approvals());
    }

    #[tokio::test]
    async fn notifications_reach_the_event_stream_normalized() {
        let (transport, _session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(json!({
            "jsonrpc": "2.0", "method": "item/completed",
            "params": { "item": { "type": "agentMessage", "text": "hi" } },
        }));
        let event = events.recv().await.unwrap();
        assert_eq!(event.kind, EventKind::AssistantText);
        assert_eq!(event.data["text"], json!("hi"));
    }

    /// #1033: a parent with one child. The child's commands and messages stream on the parent's
    /// connection, and none of them may read as the parent's; each is the child's, by thread id.
    #[tokio::test]
    async fn a_child_threads_events_are_the_childs_and_never_the_parents() {
        let (transport, _session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        let spawn = json!({ "type": "collabAgentToolCall", "id": "call-1", "tool": "spawnAgent",
            "status": "inProgress", "senderThreadId": "t-1", "receiverThreadIds": ["c-1"],
            "prompt": "count the files", "model": null, "reasoningEffort": null,
            "agentsStates": {} });
        let frames = [
            json!({ "method": "item/started", "params": { "threadId": "t-1", "turnId": "p1",
                "item": spawn } }),
            json!({ "method": "thread/started", "params": { "thread": { "id": "c-1",
                "parentThreadId": "t-1", "agentNickname": "Ada", "agentRole": "explorer",
                "source": { "subAgent": { "thread_spawn": { "parent_thread_id": "t-1",
                    "depth": 1, "agent_path": "/root/ada", "agent_nickname": "Ada",
                    "agent_role": "explorer" } } } } } }),
            json!({ "method": "turn/started", "params": { "threadId": "c-1",
                "turn": { "id": "k1", "status": "inProgress" } } }),
            json!({ "method": "item/started", "params": { "threadId": "c-1", "turnId": "k1",
                "item": { "type": "commandExecution", "id": "cmd-1", "command": "ls | wc -l" } } }),
            json!({ "method": "item/completed", "params": { "threadId": "c-1", "turnId": "k1",
                "item": { "type": "commandExecution", "id": "cmd-1", "aggregatedOutput": "7",
                          "exitCode": 0 } } }),
            json!({ "method": "item/completed", "params": { "threadId": "c-1", "turnId": "k1",
                "item": { "type": "agentMessage", "id": "m-c", "text": "seven files" } } }),
            json!({ "method": "turn/completed", "params": { "threadId": "c-1",
                "turn": { "id": "k1", "status": "completed" } } }),
            json!({ "method": "item/completed", "params": { "threadId": "t-1", "turnId": "p1",
                "item": { "type": "collabAgentToolCall", "id": "call-1", "tool": "spawnAgent",
                    "status": "completed", "senderThreadId": "t-1", "receiverThreadIds": ["c-1"],
                    "agentsStates": { "c-1": { "status": "completed", "message": "seven files" } } } } }),
            json!({ "method": "item/completed", "params": { "threadId": "t-1", "turnId": "p1",
                "item": { "type": "agentMessage", "id": "m-p", "text": "there are seven" } } }),
        ];
        for frame in frames {
            transport.feed(frame);
        }
        let mut seen = Vec::new();
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .expect("an event")
                .expect("the stream stays open");
            let last = event.data["text"] == json!("there are seven");
            seen.push(event);
            if last {
                break;
            }
        }
        let (child, parent): (Vec<_>, Vec<_>) = seen
            .into_iter()
            .partition(|e| cadre_protocol::lifecycle::is_subagent_event(&e.data));

        // The parent transcript: the spawn it made, its result, its own reply — no child command.
        let parent: Vec<(EventKind, Value)> = parent
            .into_iter()
            .filter(|e| e.kind != EventKind::Status)
            .map(|e| (e.kind, e.data))
            .collect();
        assert_eq!(parent.len(), 3, "{parent:?}");
        assert_eq!(parent[0].0, EventKind::ToolCall);
        assert_eq!(parent[0].1["name"], "spawn_agent");
        assert_eq!(parent[0].1["input"]["prompt"], "count the files");
        assert_eq!(parent[0].1["input"]["target"], "c-1");
        assert_eq!(parent[1].0, EventKind::ToolResult);
        // The board's join (`agentId`) and its keep-open flag (`async`): a spawn's answer is not
        // the end of the child.
        assert_eq!(parent[1].1["agentId"], "c-1");
        assert_eq!(parent[1].1["async"], true);
        assert_eq!(parent[2].1["text"], "there are seven");

        // The child's: all of it, every event naming the child.
        assert!(
            child.iter().all(|e| e.data["subagentId"] == "c-1"),
            "{child:?}"
        );
        // The typed snapshots, #1034: split out, and the newest is the agent as it ended.
        let (snapshots, child): (Vec<_>, Vec<_>) = child
            .into_iter()
            .partition(|e| e.kind == EventKind::Subagent);
        let last: cadre_protocol::generated::SubagentData =
            serde_json::from_value(snapshots.last().expect("snapshots").data.clone()).unwrap();
        assert_eq!(last.subagent_id, "c-1");
        assert_eq!(last.tool_call_id.as_deref(), Some("call-1"));
        assert_eq!(last.prompt.as_deref(), Some("count the files"));
        assert_eq!(last.name.as_deref(), Some("Ada"));
        assert_eq!(last.agent_type.as_deref(), Some("explorer"));
        assert_eq!(last.depth, Some(1));
        assert_eq!(last.tool_uses, Some(1));
        assert_eq!(last.last_tool_name.as_deref(), Some("commandExecution"));
        assert_eq!(last.summary.as_deref(), Some("seven files"));
        assert_eq!(
            last.status,
            cadre_protocol::generated::SubagentStatus::Completed
        );
        assert_eq!(
            last.parent_subagent_id, None,
            "spawned by the session itself"
        );
        assert_eq!(last.can_stop, Some(false), "no turn in flight any more");
        let started = &child[0];
        assert_eq!(started.data["phase"], "subagent_started");
        assert_eq!(started.data["parentThreadId"], "t-1");
        assert_eq!(started.data["nickname"], "Ada");
        assert_eq!(started.data["role"], "explorer");
        assert_eq!(started.data["depth"], 1);
        let kinds: Vec<EventKind> = child.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                EventKind::Status,
                EventKind::Status,
                EventKind::ToolCall,
                EventKind::ToolResult,
                EventKind::AssistantText,
                EventKind::Status,
            ]
        );
        assert_eq!(child[2].data["input"]["command"], "ls | wc -l");
        assert_eq!(child[4].data["text"], "seven files");
    }

    /// #1034: one child's Stop interrupts that child's turn and nothing else; a child with no
    /// turn in flight refuses; the session-level sweep interrupts every child that has one.
    #[tokio::test]
    async fn stopping_one_child_interrupts_its_turn_only() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        for (child, turn) in [("c-1", "k1"), ("c-2", "k2")] {
            transport.feed(
                json!({ "method": "turn/started", "params": { "threadId": child,
                "turn": { "id": turn, "status": "inProgress" } } }),
            );
        }
        // A tagged status and a snapshot per child: the tracker has seen both turns.
        for _ in 0..4 {
            events.recv().await.unwrap();
        }
        // Codex answers the interrupt, then ends the turn — the second is what a stop waits for.
        let codex = |nth: usize| {
            let transport = Arc::clone(&transport);
            tokio::spawn(async move {
                let request = spin_for(|| {
                    transport
                        .sent()
                        .into_iter()
                        .filter(|v| v["method"] == "turn/interrupt")
                        .nth(nth)
                })
                .await
                .expect("a stop reaches Codex");
                transport.feed(json!({ "id": request["id"], "result": {} }));
                transport.feed(json!({ "method": "turn/completed", "params": {
                    "threadId": request["params"]["threadId"],
                    "turn": { "id": request["params"]["turnId"], "status": "interrupted" } } }));
                request
            })
        };
        let first = codex(0);
        session.stop_subagent("c-1").await.expect("stopped");
        let request = first.await.unwrap();
        assert_eq!(
            request["params"],
            json!({ "threadId": "c-1", "turnId": "k1" })
        );
        let interrupts = transport
            .sent()
            .into_iter()
            .filter(|v| v["method"] == "turn/interrupt")
            .count();
        assert_eq!(interrupts, 1, "only the named child");
        assert!(
            session.stop_subagent("c-9").await.is_err(),
            "no turn, nothing to stop"
        );

        let second = codex(1);
        assert_eq!(session.stop_all_subagents().await.expect("swept"), 1);
        let request = second.await.unwrap();
        assert_eq!(
            request["params"],
            json!({ "threadId": "c-2", "turnId": "k2" })
        );
    }

    /// An acknowledged interrupt is not a stopped agent: a child whose turn does not end is
    /// reported as possibly still running (review finding on #1034).
    #[tokio::test(start_paused = true)]
    async fn an_acknowledged_stop_whose_turn_never_ends_is_reported() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(
            json!({ "method": "turn/started", "params": { "threadId": "c-1",
            "turn": { "id": "k1", "status": "inProgress" } } }),
        );
        events.recv().await.unwrap();
        events.recv().await.unwrap();
        let ack = tokio::spawn({
            let transport = Arc::clone(&transport);
            async move {
                let request = spin_for(|| {
                    transport
                        .sent()
                        .into_iter()
                        .find(|v| v["method"] == "turn/interrupt")
                })
                .await
                .expect("a stop reaches Codex");
                transport.feed(json!({ "id": request["id"], "result": {} }));
            }
        });
        let err = session.stop_subagent("c-1").await.unwrap_err();
        assert!(err.to_string().contains("may still be running"), "{err}");
        ack.await.unwrap();
    }

    /// A child whose turn ended can no longer be answered: its approval is withdrawn, tagged, and
    /// ours stays open (review finding on #1034).
    #[tokio::test]
    async fn a_childs_approval_is_withdrawn_when_its_turn_ends() {
        let (transport, session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        for (id, thread) in [("a1", "c-1"), ("a2", "t-1")] {
            transport.feed(json!({
                "jsonrpc": "2.0", "id": id, "method": "item/commandExecution/requestApproval",
                "params": { "threadId": thread, "turnId": "k1", "itemId": "i", "command": "ls" },
            }));
        }
        events.recv().await.unwrap();
        events.recv().await.unwrap();
        transport.feed(
            json!({ "method": "turn/completed", "params": { "threadId": "c-1",
            "turn": { "id": "k1", "status": "interrupted" } } }),
        );
        let mut withdrawn = Vec::new();
        for _ in 0..3 {
            let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .expect("the withdrawal arrives")
                .unwrap();
            if event.kind == EventKind::PermissionWithdrawn {
                withdrawn.push(event.data);
            }
        }
        assert_eq!(withdrawn.len(), 1, "{withdrawn:?}");
        assert_eq!(withdrawn[0]["requestId"], "a1");
        assert_eq!(withdrawn[0]["subagentId"], "c-1");
        // An answer that raced the withdrawal is moot, not an error the daemon would roll back.
        session
            .respond_permission("a1", true, ApprovalScope::Once, None)
            .await
            .expect("a late answer to a withdrawn question is accepted and dropped");
        assert!(session
            .respond_permission("nope", true, ApprovalScope::Once, None)
            .await
            .is_err());
    }

    /// A child's own spawn names its grandchild's brief and call, as ours names our children's.
    #[tokio::test]
    async fn a_childs_spawn_joins_onto_the_grandchild() {
        let (transport, _session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(
            json!({ "method": "item/completed", "params": { "threadId": "c-1",
            "item": { "type": "collabAgentToolCall", "id": "call-g", "tool": "spawnAgent",
                "status": "completed", "receiverThreadIds": ["g-1"], "prompt": "dig deeper",
                "agentsStates": {} } } }),
        );
        let mut grandchild = None;
        while grandchild.is_none() {
            let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .expect("the grandchild's snapshot arrives")
                .unwrap();
            if event.kind == EventKind::Subagent && event.data["subagentId"] == "g-1" {
                grandchild = Some(event.data);
            }
        }
        let g = grandchild.unwrap();
        assert_eq!(g["toolCallId"], "call-g");
        assert_eq!(g["prompt"], "dig deeper");
    }

    /// A child's approval is still raised here, because a person must answer it — and it names
    /// the child. Ours does not.
    #[tokio::test]
    async fn a_childs_approval_is_raised_and_names_the_child() {
        let (transport, _session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        for (id, thread) in [("a1", "c-1"), ("a2", "t-1")] {
            transport.feed(json!({
                "jsonrpc": "2.0", "id": id, "method": "item/commandExecution/requestApproval",
                "params": { "threadId": thread, "turnId": "k1", "itemId": "i", "command": "ls" },
            }));
        }
        let child = events.recv().await.unwrap();
        assert_eq!(child.kind, EventKind::PermissionRequest);
        assert_eq!(child.data["subagentId"], "c-1");
        let own = events.recv().await.unwrap();
        assert_eq!(own.kind, EventKind::PermissionRequest);
        assert!(own.data.get("subagentId").is_none(), "{own:?}");
    }

    /// A child's MCP servers are the child's: their startup must not touch our roster.
    #[tokio::test]
    async fn a_childs_mcp_startup_does_not_touch_the_parents_roster() {
        let (transport, _session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(
            json!({ "method": "mcpServer/startupStatus/updated", "params": {
            "threadId": "c-1", "name": "docs", "status": "failed", "error": "child only" } }),
        );
        transport.feed(
            json!({ "method": "item/completed", "params": { "threadId": "t-1",
            "item": { "type": "agentMessage", "text": "marker" } } }),
        );
        let next = events.recv().await.unwrap();
        assert_eq!(next.kind, EventKind::AssistantText, "{next:?}");
    }

    /// A resumed thread's id is known before the server answers, so a child's frame that arrives
    /// first is still the child's.
    #[tokio::test]
    async fn a_resumed_session_routes_a_child_frame_that_beats_the_resume_answer() {
        let transport = ScriptedTransport::new(None);
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let feeding = Arc::clone(&transport);
        let driver = tokio::spawn(async move {
            assert!(feeding.wrote(1).await);
            feeding.feed(json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
            assert!(feeding.wrote(3).await);
            feeding.feed(
                json!({ "method": "item/completed", "params": { "threadId": "c-1",
                "item": { "type": "agentMessage", "text": "from the child" } } }),
            );
            feeding.feed(
                json!({ "jsonrpc": "2.0", "id": 2, "result": { "thread": { "id": "t-old" } } }),
            );
        });
        let mut opts = SpawnOptions::new("/repo");
        opts.args.insert("resumeThreadId".into(), json!("t-old"));
        let (_session, mut events) = adapter.start(opts).await.expect("started");
        driver.await.unwrap();
        loop {
            let event = events.recv().await.unwrap();
            if event.kind == EventKind::AssistantText {
                assert_eq!(event.data["subagentId"], "c-1", "{event:?}");
                break;
            }
        }
    }

    /// A child's turn ending is not ours: while our own turn runs, the child's `turn/completed`
    /// must not reach the turn tracking (which would settle a Stop against the wrong turn).
    #[tokio::test]
    async fn a_child_turn_completing_does_not_complete_ours() {
        let (transport, _session, mut events) = started(SpawnOptions::new("/repo"), "t-1").await;
        transport.feed(
            json!({ "method": "turn/started", "params": { "threadId": "c-1",
            "turn": { "id": "k1", "status": "inProgress" } } }),
        );
        transport.feed(
            json!({ "method": "turn/completed", "params": { "threadId": "c-1",
            "turn": { "id": "k1", "status": "completed" } } }),
        );
        for _ in 0..2 {
            let event = events.recv().await.unwrap();
            assert_eq!(event.data["subagentId"], "c-1", "{event:?}");
        }
    }

    /// A `thread/start` the server refuses must not leave the server running (#1001 review).
    #[tokio::test]
    async fn a_failed_handshake_closes_the_server_it_started() {
        let transport = ScriptedTransport::new(None);
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let feeding = Arc::clone(&transport);
        let driver = tokio::spawn(async move {
            assert!(feeding.wrote(1).await, "initialize was never sent");
            feeding.feed(json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
            assert!(feeding.wrote(3).await, "thread/start was never sent");
            feeding.feed(json!({
                "jsonrpc": "2.0", "id": 2,
                "error": { "code": -32600, "message": "model not supported" }
            }));
        });
        let failed = adapter.start(SpawnOptions::new("/repo")).await;
        driver.await.unwrap();
        assert!(failed.is_err(), "the refused thread/start fails the start");
        assert!(
            transport.was_closed(),
            "and the server it started is closed"
        );
    }

    /// A caller-set start-up deadline closes a server that never answers the handshake.
    #[tokio::test]
    async fn a_handshake_past_the_callers_deadline_closes_the_server() {
        let transport = ScriptedTransport::new(None);
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let mut opts = SpawnOptions::new("/repo");
        opts.args.insert("startupTimeoutMs".into(), json!(50));
        // Nothing ever answers `initialize`. The outer bound makes a missing deadline a failure
        // rather than a test that hangs.
        let failed = tokio::time::timeout(std::time::Duration::from_secs(5), adapter.start(opts))
            .await
            .expect("the caller's deadline ended the start");
        assert!(failed.is_err());
        assert!(transport.was_closed());
    }

    #[tokio::test]
    async fn stopping_closes_the_transport() {
        let (transport, session, _events) = started(SpawnOptions::new("/repo"), "t-1").await;
        session.stop().await.unwrap();
        assert!(transport.was_closed());
    }

    /// A working directory that does not exist must not be answered with "Check the installation",
    /// nor with the prepared "install Codex" diagnosis. Both send the reader to the wrong place, and
    /// the prepared one is the likelier of the two to fire: a missing cwd raises `NotFound` on POSIX,
    /// which is the same error kind a missing executable raises.
    #[test]
    fn a_missing_working_directory_is_named_rather_than_the_installation() {
        let resolved = CodexAppServerCommand {
            command: "/usr/bin/codex".to_owned(),
            lookup_failure: Some("Codex CLI was not found on PATH.".to_owned()),
            path_dirs: Vec::new(),
        };
        let error = std::io::Error::from(std::io::ErrorKind::NotFound);

        let missing = std::env::temp_dir()
            .join("cadre-no-such-directory-9f3a")
            .join("nested");
        assert!(
            !missing.exists(),
            "fixture must not exist: {}",
            missing.display()
        );
        let missing = missing.to_string_lossy().into_owned();

        let message = codex_spawn_error(&error, &resolved, &missing);

        assert!(
            message.contains(&missing),
            "the directory must be named: {message}"
        );
        assert!(message.contains("does not exist"), "{message}");
        assert!(
            !message.contains("Check the installation") && !message.contains("was not found"),
            "and the installation must not be blamed: {message}"
        );
    }

    /// The control: with the directory present, a `NotFound` really is the executable, and the
    /// prepared diagnosis is the right answer. Without this the check could fire unconditionally.
    #[test]
    fn a_present_working_directory_leaves_the_prepared_diagnosis_alone() {
        let resolved = CodexAppServerCommand {
            command: "/usr/bin/codex".to_owned(),
            lookup_failure: Some("Codex CLI was not found on PATH.".to_owned()),
            path_dirs: Vec::new(),
        };
        let error = std::io::Error::from(std::io::ErrorKind::NotFound);
        let here = std::env::current_dir().expect("a cwd");

        let message = codex_spawn_error(&error, &resolved, &here.to_string_lossy());

        assert_eq!(message, "Codex CLI was not found on PATH.");
    }

    /// A cwd that *is* there but is a file is a different mistake, and "does not exist" would be a
    /// second false sentence in place of the first. (Raised by an independent review.)
    #[test]
    fn a_working_directory_that_is_a_file_says_so_rather_than_claiming_it_is_absent() {
        let resolved = CodexAppServerCommand {
            command: "/usr/bin/codex".to_owned(),
            lookup_failure: Some("Codex CLI was not found on PATH.".to_owned()),
            path_dirs: Vec::new(),
        };
        let error = std::io::Error::from(std::io::ErrorKind::NotFound);
        // This source file, which is certainly a file and certainly not a directory.
        let a_file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/codex_app_server/adapter.rs"
        );

        let message = codex_spawn_error(&error, &resolved, a_file);

        assert!(message.contains("is not a directory"), "{message}");
        assert!(!message.contains("does not exist"), "{message}");
    }

    // ------------------------------------------------------------------ no-approval mode (#1417)

    /// A codex that answers every request by method, until dropped. `answer` returns the `result`,
    /// an `Err` for a JSON-RPC error, or `None` to leave a request unanswered.
    struct Responder(tokio::task::JoinHandle<()>);

    impl Drop for Responder {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    fn respond_by_method(
        transport: &Arc<ScriptedTransport>,
        answer: impl Fn(&str, &Value) -> Option<Result<Value, String>> + Send + 'static,
    ) -> Responder {
        let transport = Arc::clone(transport);
        Responder(tokio::spawn(async move {
            let mut answered = 0;
            loop {
                let sent = transport.sent();
                for frame in &sent[answered..] {
                    let (Some(id), Some(method)) = (frame.get("id"), frame["method"].as_str())
                    else {
                        continue;
                    };
                    match answer(method, &frame["params"]) {
                        Some(Ok(result)) => {
                            transport.feed(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                        }
                        Some(Err(message)) => transport.feed(json!({ "jsonrpc": "2.0", "id": id,
                            "error": { "code": -32603, "message": message } })),
                        None => {}
                    }
                }
                answered = sent.len();
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
        }))
    }

    /// The codex every test below talks to: `thread/*` answers `thread_answer`, `config/read`
    /// answers `config` (or fails when it is `None`), each `turn/start` completes at once, and the
    /// two subagent calls succeed unless `archive_fails`.
    fn codex(
        thread_answer: Value,
        config: Option<Value>,
        archive_fails: bool,
    ) -> impl Fn(&str, &Value) -> Option<Result<Value, String>> + Send + 'static {
        let turns = std::sync::atomic::AtomicUsize::new(0);
        move |method, _params| match method {
            "initialize" => Some(Ok(json!({}))),
            "thread/start" | "thread/resume" | "thread/fork" => Some(Ok(thread_answer.clone())),
            "config/read" => Some(
                config
                    .clone()
                    .map(|config| json!({ "config": config }))
                    .ok_or_else(|| "config/read is not supported".to_string()),
            ),
            "turn/start" => {
                let n = turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(Ok(
                    json!({ "turn": { "id": format!("turn-{n}"), "status": "completed" } }),
                ))
            }
            "thread/archive" if archive_fails => Some(Err("no such thread".to_string())),
            "thread/archive" | "thread/unarchive" => Some(Ok(json!({}))),
            _ => None,
        }
    }

    fn workspace_write() -> Value {
        json!({ "type": "workspaceWrite", "writableRoots": [], "networkAccess": false,
                "excludeTmpdirEnvVar": false, "excludeSlashTmp": false })
    }

    fn answer(approval: &str, sandbox: Value) -> Value {
        json!({ "thread": { "id": "t-1" }, "approvalPolicy": approval, "sandbox": sandbox })
    }

    async fn started_against(
        opts: SpawnOptions,
        codex: impl Fn(&str, &Value) -> Option<Result<Value, String>> + Send + 'static,
    ) -> (
        Arc<ScriptedTransport>,
        Box<dyn AgentSession>,
        Events,
        Responder,
    ) {
        let transport = ScriptedTransport::new(None);
        let responder = respond_by_method(&transport, codex);
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let (session, events) = adapter.start(opts).await.expect("the handshake");
        (transport, session, events, responder)
    }

    /// Let the client's read loop take what was just fed.
    async fn settle() {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }

    /// A subagent that was spawned, ran its first turn and is now idle.
    async fn idle_child(transport: &ScriptedTransport, child: &str) {
        transport.feed(json!({ "method": "thread/started",
            "params": { "thread": { "id": child, "parentThreadId": "t-1" } } }));
        transport.feed(json!({ "method": "turn/started",
            "params": { "threadId": child, "turn": { "id": format!("{child}-turn") } } }));
        transport.feed(
            json!({ "method": "turn/completed", "params": { "threadId": child,
            "turn": { "id": format!("{child}-turn"), "status": "completed" } } }),
        );
        settle().await;
    }

    fn bypassing(cwd: &str) -> SpawnOptions {
        let mut opts = SpawnOptions::new(cwd);
        opts.bypass_approvals = true;
        opts
    }

    fn frames(transport: &ScriptedTransport, method: &str) -> Vec<Value> {
        transport
            .sent()
            .into_iter()
            .filter(|frame| frame["method"] == method)
            .collect()
    }

    /// The `approvalPolicy` / `sandboxPolicy` the latest `turn/start` carried, absent ones as null.
    async fn next_turn_policy(
        transport: &ScriptedTransport,
        session: &dyn AgentSession,
    ) -> (Value, Value) {
        let before = frames(transport, "turn/start").len();
        session.send("go").await.expect("the turn to start");
        let turns = frames(transport, "turn/start");
        assert_eq!(turns.len(), before + 1, "one turn/start per send");
        let params = &turns.last().unwrap()["params"];
        (
            params.get("approvalPolicy").cloned().unwrap_or(Value::Null),
            params.get("sandboxPolicy").cloned().unwrap_or(Value::Null),
        )
    }

    /// **No-approval mode starts Codex in its own bypass**, on all three ways a thread begins, and
    /// "Ask me" starts it with `on-request` and an explicit `workspace-write` (#1436): never the
    /// person's own `sandbox_mode`, which may be full access.
    #[tokio::test]
    async fn no_approval_mode_starts_codex_with_never_and_full_access() {
        for (arg, method) in [
            (None, "thread/start"),
            (Some("resumeThreadId"), "thread/resume"),
            (Some("forkThreadId"), "thread/fork"),
        ] {
            for bypass in [true, false] {
                let mut opts = SpawnOptions::new("/repo");
                opts.bypass_approvals = bypass;
                if let Some(arg) = arg {
                    opts.args.insert(arg.into(), json!("t-1"));
                }
                let (transport, _session, _events) = started(opts, "t-1").await;
                let sent = frames(&transport, method);
                let params = &sent.first().unwrap_or_else(|| panic!("{method} was sent"))["params"];
                if bypass {
                    assert_eq!(params["approvalPolicy"], "never", "{method}");
                    assert_eq!(params["sandbox"], "danger-full-access", "{method}");
                } else {
                    assert_eq!(params["approvalPolicy"], "on-request", "{method}");
                    assert_eq!(params["sandbox"], "workspace-write", "{method}: {params}");
                }
            }
        }
    }

    /// The `approvalsReviewer` the latest `turn/start` carried, null when absent.
    async fn next_turn_reviewer(
        transport: &ScriptedTransport,
        session: &dyn AgentSession,
    ) -> Value {
        session.send("go").await.expect("the turn to start");
        frames(transport, "turn/start").last().unwrap()["params"]
            .get("approvalsReviewer")
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// **"Approve for me" starts Codex with its reviewer** on all three ways a thread begins; a
    /// resume or fork outside it names the user, because the reviewer persists with the thread; a
    /// fresh start outside it sends the request it always sent.
    #[tokio::test]
    async fn approve_for_me_starts_codex_with_its_reviewer() {
        for (arg, method) in [
            (None, "thread/start"),
            (Some("resumeThreadId"), "thread/resume"),
            (Some("forkThreadId"), "thread/fork"),
        ] {
            for auto in [true, false] {
                let mut opts = SpawnOptions::new("/repo");
                if auto {
                    opts.permission_mode = Some("auto".into());
                }
                if let Some(arg) = arg {
                    opts.args.insert(arg.into(), json!("t-1"));
                }
                let (transport, _session, _events) = started(opts, "t-1").await;
                let params = &frames(&transport, method)[0]["params"];
                assert_eq!(params["approvalPolicy"], "on-request", "{method}");
                assert_eq!(params["sandbox"], "workspace-write", "{method}: {params}");
                match (auto, arg) {
                    (true, _) => assert_eq!(params["approvalsReviewer"], "auto_review", "{method}"),
                    (false, None) => assert!(params.get("approvalsReviewer").is_none(), "{params}"),
                    (false, Some(_)) => assert_eq!(params["approvalsReviewer"], "user", "{method}"),
                }
            }
        }
    }

    /// On a live chat: in sends the reviewer on the next turn, once; out sends the user back.
    #[tokio::test]
    async fn approve_for_me_switches_live_and_leaving_it_sends_the_user() {
        let mut thread = answer("on-request", workspace_write());
        thread["approvalsReviewer"] = json!("user");
        let (transport, session, _events, _codex) =
            started_against(SpawnOptions::new("/repo"), codex(thread, None, false)).await;
        assert_eq!(
            next_turn_reviewer(&transport, session.as_ref()).await,
            Value::Null
        );
        session.set_permission_mode("auto").await.expect("in");
        assert_eq!(
            next_turn_reviewer(&transport, session.as_ref()).await,
            json!("auto_review")
        );
        assert_eq!(
            next_turn_reviewer(&transport, session.as_ref()).await,
            Value::Null,
            "persisted by Codex, so sent once"
        );
        session
            .set_permission_mode("default")
            .await
            .expect("out, at rest");
        assert_eq!(
            next_turn_reviewer(&transport, session.as_ref()).await,
            json!("user")
        );
        assert!(
            session.set_permission_mode("plan").await.is_err(),
            "Codex has no plan mode"
        );
    }

    /// Leaving "Approve for me" waits for a running turn, which keeps the reviewer it started with.
    #[tokio::test]
    async fn approve_for_me_cannot_be_left_while_a_codex_turn_is_running() {
        let mut opts = SpawnOptions::new("/repo");
        opts.permission_mode = Some("auto".into());
        let mut thread = answer("on-request", workspace_write());
        thread["approvalsReviewer"] = json!("auto_review");
        let (transport, session, _events, _codex) =
            started_against(opts, codex(thread, None, false)).await;
        transport.feed(json!({ "method": "turn/started",
            "params": { "threadId": "t-1", "turn": { "id": "turn-x" } } }));
        settle().await;
        let refused = session
            .set_permission_mode("default")
            .await
            .expect_err("a running turn refuses the switch")
            .to_string();
        assert!(refused.contains("Approve for me"), "{refused}");
        transport.feed(json!({ "method": "turn/completed",
            "params": { "threadId": "t-1", "turn": { "id": "turn-x", "status": "completed" } } }));
        settle().await;
        session
            .set_permission_mode("default")
            .await
            .expect("at rest");
        assert_eq!(
            next_turn_reviewer(&transport, session.as_ref()).await,
            json!("user")
        );
    }

    /// A thread already in the bypass is turned as it always was; leaving it sends `on-request` and
    /// the configured sandbox on the next turn, once, and never full access.
    #[tokio::test]
    async fn leaving_no_approval_mode_sandboxes_the_next_turn_and_those_after() {
        let (transport, session, _events, _codex) = started_against(
            bypassing("/repo"),
            codex(
                answer("never", json!({ "type": "dangerFullAccess" })),
                Some(json!({ "sandbox_mode": "workspace-write" })),
                false,
            ),
        )
        .await;
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await,
            (Value::Null, Value::Null),
            "the thread already runs the bypass"
        );

        session
            .set_approvals_bypassed(false)
            .await
            .expect("at rest");
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await,
            (json!("on-request"), workspace_write())
        );
        assert_eq!(
            frames(&transport, "config/read")[0]["params"]["cwd"],
            "/repo"
        );
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await,
            (Value::Null, Value::Null),
            "the override persists in Codex, so it is sent once"
        );
    }

    /// Into no-approval mode on a live chat: the next turn runs the bypass, and the way back out
    /// restores the sandbox this chat started with — without asking the configuration.
    #[tokio::test]
    async fn a_live_switch_in_and_out_round_trips_the_chats_own_sandbox() {
        let (transport, session, _events, _codex) = started_against(
            SpawnOptions::new("/repo"),
            codex(answer("on-request", workspace_write()), None, false),
        )
        .await;
        session.set_approvals_bypassed(true).await.expect("always");
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await,
            (json!("never"), json!({ "type": "dangerFullAccess" }))
        );
        session
            .set_approvals_bypassed(false)
            .await
            .expect("at rest");
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await,
            (json!("on-request"), workspace_write())
        );
        assert!(frames(&transport, "config/read").is_empty());
    }

    /// **Approvals cannot come back while a turn runs**: Codex keeps the sandbox a turn started
    /// with, so the switch is refused, nothing changes, and the same switch succeeds at rest.
    #[tokio::test]
    async fn approvals_cannot_come_back_while_a_codex_turn_is_running() {
        let (transport, session, _events, _codex) = started_against(
            bypassing("/repo"),
            codex(
                answer("never", json!({ "type": "dangerFullAccess" })),
                Some(json!({ "sandbox_mode": "read-only" })),
                false,
            ),
        )
        .await;
        transport.feed(json!({ "method": "turn/started",
            "params": { "threadId": "t-1", "turn": { "id": "turn-x" } } }));
        settle().await;
        let refused = session
            .set_approvals_bypassed(false)
            .await
            .expect_err("a running turn refuses the switch")
            .to_string();
        assert!(refused.contains("still replying"), "{refused}");

        transport.feed(json!({ "method": "turn/completed",
            "params": { "threadId": "t-1", "turn": { "id": "turn-x", "status": "completed" } } }));
        settle().await;
        session
            .set_approvals_bypassed(false)
            .await
            .expect("at rest the switch goes through");
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await.0,
            json!("on-request")
        );
    }

    /// **A subagent keeps the sandbox it was spawned with**, so one still working refuses the
    /// switch, and an idle one is unloaded so its next use reloads it under the parent's policy.
    #[tokio::test]
    async fn subagents_started_without_approvals_are_waited_for_then_unloaded() {
        let (transport, session, _events, _codex) = started_against(
            bypassing("/repo"),
            codex(
                answer("never", json!({ "type": "dangerFullAccess" })),
                Some(json!({ "sandbox_mode": "read-only" })),
                false,
            ),
        )
        .await;
        transport.feed(json!({ "method": "thread/started",
            "params": { "thread": { "id": "c-1", "parentThreadId": "t-1" } } }));
        transport.feed(json!({ "method": "turn/started",
            "params": { "threadId": "c-1", "turn": { "id": "c-turn" } } }));
        settle().await;
        let refused = session
            .set_approvals_bypassed(false)
            .await
            .expect_err("a working subagent refuses the switch")
            .to_string();
        assert!(refused.contains("subagent"), "{refused}");
        assert!(frames(&transport, "thread/archive").is_empty());

        transport.feed(json!({ "method": "turn/completed",
            "params": { "threadId": "c-1", "turn": { "id": "c-turn", "status": "completed" } } }));
        settle().await;
        session
            .set_approvals_bypassed(false)
            .await
            .expect("an idle subagent is unloaded and the switch goes through");
        assert_eq!(
            frames(&transport, "thread/archive")[0]["params"]["threadId"],
            "c-1"
        );
        assert_eq!(
            frames(&transport, "thread/unarchive")[0]["params"]["threadId"],
            "c-1"
        );
    }

    /// A subagent that cannot be unloaded refuses the switch, and Codex is not told "Ask me" — the
    /// picker stays on what is really true.
    #[tokio::test]
    async fn a_subagent_that_cannot_be_unloaded_refuses_the_switch() {
        let (transport, session, _events, _codex) = started_against(
            bypassing("/repo"),
            codex(
                answer("never", json!({ "type": "dangerFullAccess" })),
                Some(json!({ "sandbox_mode": "read-only" })),
                true,
            ),
        )
        .await;
        idle_child(&transport, "c-1").await;
        let refused = session.set_approvals_bypassed(false).await.unwrap_err();
        assert!(
            refused.to_string().contains("could not be unloaded"),
            "{refused}"
        );
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await,
            (Value::Null, Value::Null),
            "still in the bypass, so nothing claims otherwise"
        );
    }

    /// **A resumed chat that kept full access is sandboxed on its first "Ask me" turn.** Codex
    /// persists a turn override, so a chat last run without approvals resumes as
    /// `dangerFullAccess` even though the resume asked for `on-request`.
    #[tokio::test]
    async fn a_resume_that_comes_back_with_full_access_is_sandboxed_under_ask_me() {
        let mut opts = SpawnOptions::new("/repo");
        opts.args.insert("resumeThreadId".into(), json!("t-1"));
        let (transport, session, _events, _codex) = started_against(
            opts,
            codex(
                answer("on-request", json!({ "type": "dangerFullAccess" })),
                Some(json!({ "projects": { "/repo": { "trust_level": "trusted" } } })),
                false,
            ),
        )
        .await;
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await,
            (json!("on-request"), workspace_write())
        );
    }

    /// **The person's own `danger-full-access` never reaches "Ask me"** (#1436). A thread that
    /// reports full access under "Ask me" — a resume that was already loaded, or a Codex that did
    /// not honour the `workspace-write` it was sent — is sandboxed on its next turn, with the
    /// configuration's `[sandbox_workspace_write]` settings and not its `sandbox_mode`.
    #[tokio::test]
    async fn a_configured_full_access_sandbox_does_not_reach_ask_me() {
        for resume in [false, true] {
            let mut opts = SpawnOptions::new("/repo");
            if resume {
                opts.args.insert("resumeThreadId".into(), json!("t-1"));
            }
            let (transport, session, _events, _codex) = started_against(
                opts,
                codex(
                    answer("on-request", json!({ "type": "dangerFullAccess" })),
                    Some(json!({ "sandbox_mode": "danger-full-access",
                                 "sandbox_workspace_write": { "network_access": true } })),
                    false,
                ),
            )
            .await;
            let mut sandbox = workspace_write();
            sandbox["networkAccess"] = json!(true);
            assert_eq!(
                next_turn_policy(&transport, session.as_ref()).await,
                (json!("on-request"), sandbox),
                "resume: {resume}"
            );
            assert_eq!(
                next_turn_policy(&transport, session.as_ref()).await,
                (Value::Null, Value::Null),
                "sent once"
            );
        }
    }

    /// **Leaving no-approval mode under a configured `danger-full-access` restores
    /// `workspace-write`, not full access** (#1436): "Ask me" asks after the switch on every
    /// machine, whatever its configuration says.
    #[tokio::test]
    async fn leaving_no_approval_mode_never_restores_a_configured_full_access() {
        let (transport, session, _events, _codex) = started_against(
            bypassing("/repo"),
            codex(
                answer("never", json!({ "type": "dangerFullAccess" })),
                Some(json!({ "sandbox_mode": "danger-full-access" })),
                false,
            ),
        )
        .await;
        session
            .set_approvals_bypassed(false)
            .await
            .expect("at rest");
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await,
            (json!("on-request"), workspace_write())
        );
    }

    /// A configuration that cannot be read restores read-only, never full access.
    #[tokio::test]
    async fn an_unreadable_configuration_restores_read_only() {
        let (transport, session, _events, _codex) = started_against(
            bypassing("/repo"),
            codex(
                answer("never", json!({ "type": "dangerFullAccess" })),
                None,
                false,
            ),
        )
        .await;
        session
            .set_approvals_bypassed(false)
            .await
            .expect("at rest");
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await,
            (
                json!("on-request"),
                json!({ "type": "readOnly", "networkAccess": false })
            )
        );
    }

    /// **A child that has started but not yet reported a turn is working**: one spawned at the very
    /// end of the parent's turn would otherwise be unloaded mid-start and could spawn under the
    /// bypass after the sweep. (Raised by an independent review.)
    #[tokio::test]
    async fn a_subagent_starting_up_refuses_the_switch() {
        let (transport, session, _events, _codex) = started_against(
            bypassing("/repo"),
            codex(
                answer("never", json!({ "type": "dangerFullAccess" })),
                Some(json!({ "sandbox_mode": "read-only" })),
                false,
            ),
        )
        .await;
        transport.feed(json!({ "method": "thread/started",
            "params": { "thread": { "id": "c-1", "parentThreadId": "t-1" } } }));
        settle().await;
        let refused = session.set_approvals_bypassed(false).await.unwrap_err();
        assert!(refused.to_string().contains("subagent"), "{refused}");
        assert!(frames(&transport, "thread/archive").is_empty());
    }

    /// **The turn `send` started is running until it is seen to complete**, even when a late
    /// `turn/completed` from an earlier turn kept the answer from marking it active and its own
    /// `turn/started` has not arrived. (Raised by an independent review.)
    #[tokio::test]
    async fn a_started_turn_not_yet_announced_still_refuses_the_switch() {
        let transport = ScriptedTransport::new(None);
        let feeder = Arc::clone(&transport);
        let inner = codex(
            answer("never", json!({ "type": "dangerFullAccess" })),
            Some(json!({ "sandbox_mode": "read-only" })),
            false,
        );
        let _codex = respond_by_method(&transport, move |method, params| {
            if method == "turn/start" {
                // An earlier turn's completion lands first, then the answer for this one.
                feeder.feed(
                    json!({ "method": "turn/completed", "params": { "threadId": "t-1",
                    "turn": { "id": "turn-old", "status": "completed" } } }),
                );
                return Some(Ok(
                    json!({ "turn": { "id": "turn-new", "status": "inProgress" } }),
                ));
            }
            inner(method, params)
        });
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let (session, _events) = adapter
            .start(bypassing("/repo"))
            .await
            .expect("the handshake");
        session.send("go").await.expect("the turn to start");
        settle().await;
        let refused = session.set_approvals_bypassed(false).await.unwrap_err();
        assert!(refused.to_string().contains("still replying"), "{refused}");

        transport.feed(
            json!({ "method": "turn/completed", "params": { "threadId": "t-1",
            "turn": { "id": "turn-new", "status": "completed" } } }),
        );
        settle().await;
        session
            .set_approvals_bypassed(false)
            .await
            .expect("at rest");
    }

    /// **An override whose answer never came is sent again.** A `turn/start` can fail, or its
    /// `send` be dropped, after Codex took the override; the way out must not depend on having read
    /// the answer. (Raised by an independent review.)
    #[tokio::test]
    async fn a_bypass_turn_that_failed_still_gets_the_way_out() {
        let failed = std::sync::atomic::AtomicBool::new(false);
        let inner = codex(answer("on-request", workspace_write()), None, false);
        let (transport, session, _events, _codex) =
            started_against(SpawnOptions::new("/repo"), move |method, params| {
                if method == "turn/start" && !failed.swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    return Some(Err("the turn did not start".to_string()));
                }
                inner(method, params)
            })
            .await;
        session.set_approvals_bypassed(true).await.expect("always");
        assert!(session.send("go").await.is_err(), "the first turn fails");
        session
            .set_approvals_bypassed(false)
            .await
            .expect("at rest");
        assert_eq!(
            next_turn_policy(&transport, session.as_ref()).await,
            (json!("on-request"), workspace_write())
        );
    }

    /// **An `unarchive` that never answers does not hold the session**: the child is already
    /// unloaded, so the switch completes once the bound passes, and later messages are not stuck
    /// behind it. (Raised by an independent review.)
    #[tokio::test(start_paused = true)]
    async fn an_unanswered_unarchive_does_not_hold_the_switch() {
        let inner = codex(
            answer("never", json!({ "type": "dangerFullAccess" })),
            Some(json!({ "sandbox_mode": "read-only" })),
            false,
        );
        let (transport, session, _events, _codex) =
            started_against(bypassing("/repo"), move |method, params| {
                (method != "thread/unarchive").then(|| inner(method, params))?
            })
            .await;
        idle_child(&transport, "c-1").await;
        tokio::time::timeout(
            std::time::Duration::from_secs(60),
            session.set_approvals_bypassed(false),
        )
        .await
        .expect("the switch to finish within the bound")
        .expect("an unarchive failure is survived");
        assert_eq!(frames(&transport, "thread/unarchive").len(), 1);
    }

    /// **A turn that ended does not keep refusing**, even when the next turn's answer already said
    /// it was over: retiring turns by comparing with only the latest completion refused for ever
    /// after a short turn. (Raised by the second independent review.)
    #[tokio::test]
    async fn a_short_turn_after_a_long_one_does_not_wedge_the_switch() {
        let transport = ScriptedTransport::new(None);
        let feeder = Arc::clone(&transport);
        let inner = codex(
            answer("never", json!({ "type": "dangerFullAccess" })),
            Some(json!({ "sandbox_mode": "read-only" })),
            false,
        );
        let turns = std::sync::atomic::AtomicUsize::new(0);
        let _codex = respond_by_method(&transport, move |method, params| {
            if method != "turn/start" {
                return inner(method, params);
            }
            let n = turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let id = format!("turn-{n}");
            if n == 0 {
                // A: answered as running, its completion arrives later.
                return Some(Ok(json!({ "turn": { "id": id, "status": "inProgress" } })));
            }
            // B: over before its answer was read.
            feeder.feed(
                json!({ "method": "turn/completed", "params": { "threadId": "t-1",
                "turn": { "id": id, "status": "completed" } } }),
            );
            Some(Ok(json!({ "turn": { "id": id, "status": "completed" } })))
        });
        let adapter = CodexAppServerAdapter::scripted(Arc::clone(&transport));
        let (session, _events) = adapter
            .start(bypassing("/repo"))
            .await
            .expect("the handshake");
        session.send("a").await.expect("turn A");
        transport.feed(
            json!({ "method": "turn/completed", "params": { "threadId": "t-1",
            "turn": { "id": "turn-0", "status": "completed" } } }),
        );
        settle().await;
        session.send("b").await.expect("turn B");
        settle().await;
        session
            .set_approvals_bypassed(false)
            .await
            .expect("both turns ended, so the switch goes through");
    }

    /// **A `send` dropped after writing its `turn/start` still counts as a turn**: until some turn
    /// of ours is seen to end, approvals cannot come back. (Raised by the second independent review.)
    #[tokio::test]
    async fn a_dropped_send_still_holds_the_switch_until_its_turn_ends() {
        let inner = codex(
            answer("never", json!({ "type": "dangerFullAccess" })),
            Some(json!({ "sandbox_mode": "read-only" })),
            false,
        );
        let (transport, session, _events, _codex) = started_against(
            bypassing("/repo"),
            // `turn/start` is never answered.
            move |method, params| (method != "turn/start").then(|| inner(method, params))?,
        )
        .await;
        let session: Arc<dyn AgentSession> = Arc::from(session);
        let sending = Arc::clone(&session);
        let send = tokio::spawn(async move { sending.send("go").await });
        assert!(
            spin_for(|| (!frames(&transport, "turn/start").is_empty()).then_some(()))
                .await
                .is_some(),
            "turn/start was written"
        );
        send.abort();
        let _ = send.await;
        let refused = session.set_approvals_bypassed(false).await.unwrap_err();
        assert!(refused.to_string().contains("still replying"), "{refused}");

        // Codex ran it all the same, and it ended.
        transport.feed(json!({ "method": "turn/started",
            "params": { "threadId": "t-1", "turn": { "id": "turn-z" } } }));
        transport.feed(
            json!({ "method": "turn/completed", "params": { "threadId": "t-1",
            "turn": { "id": "turn-z", "status": "completed" } } }),
        );
        settle().await;
        session
            .set_approvals_bypassed(false)
            .await
            .expect("at rest");
    }

    /// #999: direct input to a Codex child thread uses `turn/start` (or `turn/steer` mid-turn),
    /// and a multi-agent v2 refusal flips `canInput` to `false` on a fresh snapshot.
    #[tokio::test]
    async fn send_subagent_input_routes_to_child_and_handles_v2_refusal() {
        let reject_v2 = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reject_flag = Arc::clone(&reject_v2);
        let inner = codex(
            answer("on-request", json!({ "type": "workspaceWrite" })),
            None,
            false,
        );
        let (transport, session, mut events, _codex) =
            started_against(SpawnOptions::new("/repo"), move |method, params| {
                if method == "turn/start" && params["threadId"] == "child-1" {
                    if reject_flag.load(std::sync::atomic::Ordering::SeqCst) {
                        return Some(Err(
                            "direct app-server input is not allowed for multi-agent v2 sub-agents"
                                .into(),
                        ));
                    }
                    return Some(Ok(
                        json!({ "turn": { "id": "ct-2", "status": "inProgress" } }),
                    ));
                }
                if method == "turn/steer" && params["threadId"] == "child-1" {
                    return Some(Ok(json!({ "turnId": params["expectedTurnId"] })));
                }
                inner(method, params)
            })
            .await;

        // Unknown child is refused before touching the wire.
        let missing = session
            .send_subagent_input("unknown-child", "hello")
            .await
            .unwrap_err();
        assert!(missing.to_string().contains("not open"), "{missing}");

        // Register child-1 with an idle open thread.
        transport.feed(json!({
            "method": "thread/started",
            "params": { "thread": { "id": "child-1", "source": { "subAgent": { "thread_spawn": { "parent_thread_id": "t-1", "depth": 1 } } } } }
        }));
        settle().await;

        // Idle child -> `turn/start` on `child-1`.
        session
            .send_subagent_input("child-1", "check the edge case")
            .await
            .expect("v1 idle turn/start");
        let starts = frames(&transport, "turn/start");
        assert!(
            starts.iter().any(|f| {
                f["params"]["threadId"] == "child-1"
                    && f["params"]["input"][0]["text"] == "check the edge case"
            }),
            "expected turn/start on child-1, got {starts:?}"
        );

        // Active turn on child-1 -> `turn/steer` with `expectedTurnId`.
        transport.feed(json!({
            "method": "turn/started",
            "params": { "threadId": "child-1", "turn": { "id": "ct-2" } }
        }));
        settle().await;
        session
            .send_subagent_input("child-1", "also check windows paths")
            .await
            .expect("v1 active turn/steer");
        let steers = frames(&transport, "turn/steer");
        assert!(
            steers.iter().any(|f| {
                f["params"]["threadId"] == "child-1"
                    && f["params"]["expectedTurnId"] == "ct-2"
                    && f["params"]["input"][0]["text"] == "also check windows paths"
            }),
            "expected turn/steer on child-1, got {steers:?}"
        );

        // Complete the turn, then simulate a multi-agent v2 refusal.
        transport.feed(json!({
            "method": "turn/completed",
            "params": { "threadId": "child-1", "turn": { "id": "ct-2", "status": "completed" } }
        }));
        settle().await;
        // Drain earlier events so we observe the fresh refusal snapshot.
        while events.try_recv().is_some() {}
        reject_v2.store(true, std::sync::atomic::Ordering::SeqCst);
        let refused = session
            .send_subagent_input("child-1", "v2 attempt")
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("direct app-server input is not allowed"),
            "{refused}"
        );

        // Fresh snapshot advertises `canInput: false`.
        let mut saw_false = false;
        while let Some(ev) = events.try_recv() {
            if ev.kind == EventKind::Subagent
                && ev.data["subagentId"] == "child-1"
                && ev.data["canInput"] == json!(false)
            {
                saw_false = true;
            }
        }
        assert!(
            saw_false,
            "expected fresh subagent snapshot with canInput: false"
        );

        // Subsequent attempts fail fast without another RPC.
        let before_count = frames(&transport, "turn/start").len();
        let again = session
            .send_subagent_input("child-1", "second v2 attempt")
            .await
            .unwrap_err();
        assert!(again.to_string().contains("multi-agent v2"), "{again}");
        assert_eq!(frames(&transport, "turn/start").len(), before_count);
    }
}
