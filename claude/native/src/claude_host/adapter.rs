//! The Claude adapter, spawning the Node host.
//!
//! # Two injected resolvers, and why neither is derived here
//!
//! - **Node** ([`NodeResolver`]): `cadred` owns `node_runtime.rs` — three-source resolution, a
//!   digest-verified install, a liveness probe, all tested. `cadre-adapter` cannot reach it
//!   (dependency direction: `cadred` depends on this crate), so it is injected, exactly as
//!   `asset_studio::supervisor::NodeLauncher` takes its resolver.
//! - **`claude`** ([`ClaudeHostAdapter::with_executable`]): `crate::claude::executable` owns the
//!   search, `CADRE_CLAUDE_PATH` and the npm-shim refusal. This module calls it rather than
//!   restating it, because a second answer to "which claude" is the defect that killed the packaged
//!   engine once.
//!
//! # A missing Node is a refusal
//!
//! `probe()` reports unavailable when no Node resolves, so the daemon says so on the roster rather
//! than spawning a host that cannot start. That is the owner's "node is mandatory": before this
//! migration only plugin services needed one, and now a Claude session does too.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use cadre_protocol::generated::{EventKind, Vendor};
use serde_json::json;

use crate::claude::executable::resolve_claude_executable;
use cadre_adapter::availability::{AdapterAvailability, AvailabilityProbe};
use cadre_adapter::jsonrpc::{ClientHandlers, JsonRpcClient, Transport};
use cadre_adapter::path_search::PathSearchDeps;
use cadre_adapter::queue;
use cadre_adapter::types::{
    AdapterCapabilities, AdapterError, AgentAdapter, AgentSession, SpawnOptions,
};
use cadre_adapter::version::VersionProbe;

use super::session::ClaudeHostSession;

/// Which Node to run the host with, asked at every spawn. `Err` is the sentence a person reads.
///
/// The same shape `asset_studio::supervisor::NodeResolver` uses, and for its reason: a Node chosen
/// or downloaded in Settings has to take effect on the next spawn, not at daemon start.
pub type NodeResolver = Arc<dyn Fn() -> Result<PathBuf, String> + Send + Sync>;

/// The method that opens a session.
const START: &str = "start";
/// How long the host gets to answer `start` before it is treated as hung.
///
/// Generous: the host spawns `claude` and the SDK performs a handshake inside this window. A
/// failure to start at all is caught by the spawn itself, so this bound exists only for a host that
/// is alive and never answers.
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

pub struct ClaudeHostAdapter {
    /// Where the host script lives, resolved once at construction.
    host_script: PathBuf,
    /// The Node to run it with. Injected; see the module header.
    node: NodeResolver,
    /// A caller's own `claude`, which outranks the search.
    executable: Option<String>,
    version_of: Option<Arc<VersionProbe>>,
    /// Where a harvest files its list. `None` reads the process-wide catalog, which is what a
    /// registry built without one wants — the same arrangement `ClaudeAdapter` uses.
    models: Option<Arc<cadre_adapter::models::ModelCatalog>>,
    /// The process-wide availability probe, so a roster read does not walk `PATH` per call.
    probe: std::sync::OnceLock<&'static AvailabilityProbe>,
}

impl std::fmt::Debug for ClaudeHostAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeHostAdapter")
            .field("host_script", &self.host_script)
            .field("executable", &self.executable)
            .finish()
    }
}

impl ClaudeHostAdapter {
    /// A driver that resolves Node through `node` and `claude` through the shared search.
    #[must_use]
    pub fn new(host_script: impl Into<PathBuf>, node: NodeResolver) -> Self {
        Self {
            host_script: host_script.into(),
            node,
            executable: None,
            version_of: None,
            models: None,
            probe: std::sync::OnceLock::new(),
        }
    }

    /// Where a harvest files its list: a caller's own catalog, else the process-wide one.
    ///
    /// `ClaudeAdapter::catalog`'s arrangement, and for its reason — a test that files into the
    /// process-wide catalog cannot run beside another one, so the seam exists.
    fn catalog(&self) -> Arc<cadre_adapter::models::ModelCatalog> {
        match &self.models {
            Some(catalog) => Arc::clone(catalog),
            None => cadre_adapter::models::model_catalog(),
        }
    }

    /// File harvests here rather than in the process-wide catalog.
    #[must_use]
    pub fn with_models(mut self, catalog: Arc<cadre_adapter::models::ModelCatalog>) -> Self {
        self.models = Some(catalog);
        self
    }

    /// Pin the `claude` this adapter starts, skipping the search — `claude_availability`'s rule:
    /// a caller who already knows where it is must not be denied a session because a `PATH` walk
    /// would have failed.
    #[must_use]
    pub fn with_executable(mut self, executable: impl Into<String>) -> Self {
        self.executable = Some(executable.into());
        self
    }

    #[must_use]
    pub fn with_versions(mut self, probe: Arc<VersionProbe>) -> Self {
        self.version_of = Some(probe);
        self
    }

    /// The `claude` this adapter would start: a pinned path, else the shared search.
    fn resolved_executable(&self) -> Result<String, String> {
        match &self.executable {
            Some(path) => Ok(path.clone()),
            None => resolve_claude_executable(&PathSearchDeps::host(), super::CLAUDE_SPAWN),
        }
    }

    /// The `claude` probe, memoised per process.
    ///
    /// `OnceLock<&'static …>` because [`crate::claude::support::claude_availability`] already owns
    /// the memo — this exists only to avoid re-entering its registry on every `daemon.info`.
    fn availability(&self) -> &'static AvailabilityProbe {
        self.probe
            .get_or_init(|| crate::claude::support::claude_availability(super::CLAUDE_SPAWN))
    }

    /// Spawn the host child.
    ///
    /// No `claude` parameter: the executable travels on the `start` frame rather than the command
    /// line, so there is one code path whether or not a caller pinned one — and one place a
    /// resolver's refusal can be reported from.
    fn spawn_host(&self, opts: &SpawnOptions) -> Result<tokio::process::Child, AdapterError> {
        let node = (self.node)().map_err(AdapterError::Unavailable)?;
        let policy = self.sandbox_policy(opts);
        let mut command =
            cadre_process::sandbox::tokio_command(&node, policy).map_err(AdapterError::Io)?;
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        /*
          **`current_dir` only when there is one.** `SpawnOptions::default().cwd` is `""`, and
          `current_dir("")` fails the spawn outright (`os error 123` on Windows) rather than
          inheriting the daemon's directory. The deleted Rust Claude driver guarded this, and so does
          `codex_app_server`'s spawn next door — whose own comment records that the Claude side "had
          exactly one and it cost every model refresh on that platform". That guard was lost in this
          port: an empty `cwd` would now fail before the handshake, and the reader would see a spawn
          failure rather than a session. (Raised by an independent review.)
        */
        if !opts.cwd.is_empty() {
            command.current_dir(&opts.cwd);
        }
        if opts.isolated_provider_account {
            command
                .env_clear()
                .envs(cadre_adapter::provider_auth::without_auth(
                    Vendor::Claude,
                    std::env::vars().collect(),
                ));
        }
        command
            .arg(&self.host_script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            // Inherited, not piped: the host writes diagnostics there and the supervision layer
            // captures them. Piping would mean this crate owning a second drain loop for text it
            // does not read.
            .stderr(std::process::Stdio::inherit())
            /*
              `env` merged **over** the daemon's own, never substituted — `SpawnOptions::env`'s
              documented rule. `envs` adds to the inherited set; `env_clear` would strip `PATH` and
              the credentials, which is the failure that rule exists to prevent.
            */
            .envs(&opts.env)
            .kill_on_drop(true)
            .spawn()
            .map_err(AdapterError::Io)
    }

    fn sandbox_policy(&self, opts: &SpawnOptions) -> cadre_process::sandbox::Policy {
        let cwd = (!opts.cwd.is_empty()).then(|| std::path::Path::new(&opts.cwd));
        let mut policy = cadre_process::sandbox::Policy::for_cwd(cwd);
        policy.forward_env = opts.env.keys().cloned().collect();
        // The packaged host is self-contained and may live in the denied private state tree.
        policy.allow_read.push(self.host_script.clone());
        policy
    }

    /// Spawn a host, ask it to open a session, take the handshake result, and kill it.
    ///
    /// The harvest's whole procedure. It does **not** go through [`AgentAdapter::start`]: that
    /// returns a `Box<dyn AgentSession>`, and the handshake result would then have to be read back
    /// out through the trait, which has no method for it. Spawning here keeps the value where it is
    /// produced — the deleted `cadre-claude-sdk` did the same, waiting for the `initialize` response and
    /// dropping the session around it.
    ///
    /// Bounded by [`START_TIMEOUT`], the same as a real spawn: a harvest that hung would hold a
    /// Refresh button open for ever.
    async fn handshake(
        &self,
        opts: &SpawnOptions,
        executable: &str,
    ) -> Result<serde_json::Value, String> {
        let child = self.spawn_host(opts).map_err(|err| err.to_string())?;
        let transport = Arc::new(HostTransport::new(child).map_err(|err| err.to_string())?);
        let client = JsonRpcClient::new(Arc::clone(&transport) as Arc<dyn Transport>);
        // No handlers: nothing drives this session, so there is nothing to route. `start`'s own
        // reply is the only thing read.
        client.start(ClientHandlers {
            on_notification: Box::new(|_, _| {}),
            on_server_request: Box::new(|_, _, _| {}),
        });

        let request = json!({
            "executable": executable,
            "cwd": opts.cwd,
            "env": opts.env,
        });
        let reply = match tokio::time::timeout(START_TIMEOUT, client.request(START, request)).await
        {
            Ok(Ok(reply)) => reply,
            Ok(Err(reason)) => {
                client.close();
                return Err(reason);
            }
            Err(_) => {
                client.close();
                return Err("the Claude host did not answer within a minute".to_string());
            }
        };
        // Killed before the value is returned, so a host nobody will speak to again is not left
        // running for the life of the daemon.
        client.close();
        Ok(reply
            .get("init")
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    }
}

#[async_trait]
impl AgentAdapter for ClaudeHostAdapter {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn vendor(&self) -> Vendor {
        Vendor::Claude
    }

    fn capabilities(&self) -> AdapterCapabilities {
        AdapterCapabilities {
            interactive_approvals: true,
            mode: None,
        }
    }

    /// Available when **both** halves resolve: a `claude` to drive and a Node to drive it with.
    ///
    /// Node is checked first and reported first, because "no Node" is the newer requirement and the
    /// more surprising one — a machine with Claude Code installed but no Node on `PATH` is exactly
    /// the case this migration introduces.
    fn probe(&self) -> Option<AdapterAvailability> {
        if let Err(reason) = (self.node)() {
            return Some(AdapterAvailability::Unavailable {
                reason: format!("the Claude host needs Node.js: {reason}"),
            });
        }
        Some(self.availability().check())
    }

    /// The `claude` this adapter would start — **the machine's**, not the host's.
    ///
    /// The Providers page asks which `claude` would run, and the answer is the resolved executable.
    /// A caller's own override outranks the search, for `probe`'s reason.
    fn executable(&self) -> Option<Result<String, String>> {
        Some(self.resolved_executable())
    }

    /// Whatever the last claude session on this machine learned. Never a probe — see
    /// [`cadre_adapter::models`].
    ///
    /// The same catalog the old driver read, and for its reason: this is answered on every roster
    /// read, so it must not walk `PATH` or start a process.
    fn models(&self) -> Vec<cadre_protocol::generated::MachineModel> {
        self.catalog().for_vendor(Vendor::Claude)
    }

    /// What became of the last harvest, so an empty [`Self::models`] can be read for what it is.
    ///
    /// Without this, "the harvest has not run" and "the harvest ran and failed" are one observation
    /// and a client can only say *"nothing harvested yet"* — true on a fresh daemon, a lie on one
    /// whose vendor refused an hour ago.
    fn harvest(&self) -> Option<cadre_protocol::generated::MachineModelHarvest> {
        self.catalog().harvest_of(Vendor::Claude)
    }

    /// Start a `claude` for its handshake alone, read the model list out of it, and stop.
    ///
    /// **A `start` with the session discarded**, which is what makes this cheap: the host returns
    /// the handshake's own result on `start`, so this spawns a host, reads `init` off the reply, and
    /// kills it. No second code path through the SDK and no new protocol — the deleted `cadre-claude-sdk` did
    /// the same thing, waiting for the `initialize` response and dropping the session.
    ///
    /// It deliberately does **not** go through [`AgentAdapter::start`]: that returns a
    /// `Box<dyn AgentSession>`, and the handshake result would then have to be read back out
    /// through the trait, which has no method for it. Spawning here keeps the value where it is
    /// produced.
    ///
    /// The stamp is taken **before** the spawn, `claude` having been observed to upgrade itself in
    /// place: a list from the old build filed under the new build's identity reads as current for
    /// ever.
    async fn refresh_models(&self) -> cadre_protocol::generated::ModelHarvestOutcome {
        use cadre_protocol::generated::ModelHarvestOutcome;

        let executable = match self.resolved_executable() {
            Ok(path) => path,
            Err(err) => {
                let detail = format!("CADRE cannot find claude on this machine: {err}");
                self.catalog().record_outcome(
                    Vendor::Claude,
                    ModelHarvestOutcome::VendorError,
                    Some(detail),
                );
                return ModelHarvestOutcome::VendorError;
            }
        };
        let stamp = self.catalog().stamp_of(&executable);

        // A handshake, not a conversation: the working directory does not change the model list.
        // The executable is passed to `handshake` directly rather than through `SpawnOptions`,
        // which has no such field — an adapter's own `executable` is where a pinned path lives.
        let opts = SpawnOptions::new(".");
        let init = match self.handshake(&opts, &executable).await {
            Ok(init) => init,
            Err(err) => {
                self.catalog().record_outcome(
                    Vendor::Claude,
                    ModelHarvestOutcome::VendorError,
                    Some(err),
                );
                return ModelHarvestOutcome::VendorError;
            }
        };

        let list = cadre_adapter::models::claude_models_from_initialize(&init);
        if list.is_empty() {
            /*
              `Empty`, not a failure: the handshake answered and named no models. That is a real
              answer from a build whose list has moved somewhere CADRE does not read, and calling it
              a vendor error would send a reader looking for a broken binary.
            */
            self.catalog().record_outcome(
                Vendor::Claude,
                ModelHarvestOutcome::Empty,
                Some("the handshake carried no model list".to_string()),
            );
            return ModelHarvestOutcome::Empty;
        }
        /*
          `record` files the `Ok` outcome itself when the list is non-empty — and it does so *after*
          the list, deliberately, so a reader between the two writes sees a stale outcome beside a
          fresh list rather than the reverse. Recording the outcome here as well would be a second
          write of the same fact and would put it on the wrong side of that ordering.
        */
        self.catalog()
            .record(Vendor::Claude, &executable, stamp, list);
        ModelHarvestOutcome::Ok
    }

    async fn start(
        &self,
        opts: SpawnOptions,
    ) -> Result<(Box<dyn AgentSession>, cadre_adapter::queue::Events), AdapterError> {
        /*
          **`cliArgs` is mapped before anything else is resolved or spawned**, because a request
          whose argv cannot be expressed as the SDK's `extraArgs` is wrong on every machine. The
          whole spawn is refused, never a reduced command line; see `cli_args`' header.
        */
        let extra_args =
            super::cli_args::extra_args_for_spawn(&opts.args).map_err(AdapterError::BadRequest)?;
        /*
          Resolved **before** the spawn, so a machine with no `claude` hears that rather than
          getting a host process that starts and then fails its handshake. The refusal names the
          resolver's own fix, which is the convention `AdapterError::Unavailable` documents.
        */
        let executable = self
            .resolved_executable()
            .map_err(AdapterError::Unavailable)?;
        let child = self.spawn_host(&opts)?;
        let transport = Arc::new(HostTransport::new(child)?);
        let client = JsonRpcClient::new(transport);
        let (sink, events) = queue::channel();

        /*
          **The MCP roster, merged the way `claude_options` merges it.** This was missing from the
          first cut of this driver, and its absence is invisible: a session simply has fewer servers
          than the caller asked for, which reads as "that server failed" rather than as a driver
          that dropped them.

          Two layers, and the session's entry wins a name whole — the measurement
          `claude_options` records. The ambient half is the CLI's own servers for this directory,
          read here rather than by the CLI because `settingSources: []` deliberately stops the CLI
          reading the settings files that would carry them.
        */
        let session_mcp: Arc<std::collections::BTreeSet<String>> =
            Arc::new(opts.mcp_servers.keys().cloned().collect());
        let mcp_servers = merge_mcp(&opts);

        let (session, handlers) = ClaudeHostSession::new(
            Arc::clone(&client),
            sink.clone(),
            executable.clone(),
            Arc::clone(&session_mcp),
        );
        // What the transcript will be called, known before the CLI says so; `system/init` confirms
        // or corrects it. See [`ClaudeHostSession::vendor_session_id`].
        session.expect_native_id(expected_native_id(&opts));
        client.start(handlers);

        /*
          The handshake is a request, so a host that cannot start answers with an error and the
          caller reads it here — rather than the session being handed back and failing on the first
          turn, which would look like a broken conversation instead of a broken spawn.
        */
        let start = start_frame(&opts, &executable, mcp_servers, extra_args);
        let init =
            match tokio::time::timeout(START_TIMEOUT, client.request(START, start)).await {
                Ok(Ok(reply)) => reply,
                Ok(Err(reason)) => return Err(AdapterError::Unavailable(reason)),
                Err(_) => return Err(AdapterError::Unavailable(
                    "the Claude host did not answer within a minute; it may be a Node that cannot \
                     load the Agent SDK"
                        .to_string(),
                )),
            };

        /*
          **The model list is filed off every start, not only off a refresh.** The handshake carries
          it, and the old driver recorded it here — `catalog.record(...)` inside its own handshake
          task. Dropping it meant `models()` answered from the *built-in floor* for the life of the
          daemon: a machine that had run a dozen sessions still showed the picker it had before the
          first one, and only the explicit Refresh would have filled it. (Raised by an independent
          review.)

          The stamp is taken from the catalog, which keys on the executable — and it is read here
          rather than at spawn time because `start` has already resolved the executable above.
        */
        // Who answers approvals from here on: the CLI if the host launched it in its bypass, which a
        // root refusal turns into `default` (#1417). A host too old to say is taken at the mode
        // requested — see `VendorBypass::launched_in` for why that is the safe reading.
        session
            .vendor_bypass()
            .launched_in(launch_permission_mode(&opts), init.get("permissionMode"));

        if let Some(init) = init.get("init") {
            let list = cadre_adapter::models::claude_models_from_initialize(init);
            if !list.is_empty() {
                let stamp = self.catalog().stamp_of(&executable);
                self.catalog()
                    .record(Vendor::Claude, &executable, stamp, list);
            }
        }

        // Never fatal, `CodexAppServerAdapter::report_version`'s rule: an unreadable binary is a
        // value in the event and the session runs either way.
        let found = match &self.version_of {
            Some(probe) => probe.of(&executable).await,
            None => {
                cadre_adapter::version::version_probe()
                    .of(&executable)
                    .await
            }
        };
        sink.emit(
            EventKind::Status,
            cadre_adapter::version::VersionReport::new("claude", found, CLAUDE_EVALUATED_AGAINST)
                .status_event(),
        );

        /*
          Said before the first turn, like the resolved-mode report: a flag that lets the CLI
          approve tool calls itself is the owner's to pass, but a session carrying one must not
          look like a session whose every tool call CADRE gated (#893).
        */
        if let Some(message) = super::cli_args::self_approving_cli_args_message(&opts.args) {
            sink.emit(EventKind::Error, json!({ "message": message }));
        }

        Ok((Box::new(session), events))
    }
}

/// The vendor mode to launch in: the one the daemon named (`plan`), else the CLI's own bypass for
/// CADRE's no-approval mode (#1417), else none — the CLI's default, with CADRE's gate asking.
fn launch_permission_mode(opts: &SpawnOptions) -> Option<&str> {
    opts.permission_mode
        .as_deref()
        .or(opts.bypass_approvals.then_some(super::session::BYPASS))
}

/// Whether the spawn asked for a fork. The daemon sends `forkSession: true`, a boolean, which
/// `arg_str` (strings only) never saw — so every fork used to reach the host as a plain resume.
/// A non-empty string is still honoured, as it was.
fn fork_requested(opts: &SpawnOptions) -> bool {
    opts.arg_true("forkSession") || opts.arg_str("forkSession").is_some()
}

/// The id the CLI will file this session's transcript under, as far as the spawn says.
///
/// A plain resume continues the resumed id; a fresh session or a fork takes the `sessionId` the
/// daemon named (`start_frame` passes it, and the host only where the SDK accepts it). A fork with
/// no `sessionId` gets an id the CLI mints, which only `system/init` can tell.
fn expected_native_id(opts: &SpawnOptions) -> Option<String> {
    let named = opts
        .arg_str("sessionId")
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    match opts.arg_str("resume").filter(|id| !id.is_empty()) {
        Some(resumed) if !fork_requested(opts) => Some(resumed.to_owned()),
        Some(_) => named,
        None => named,
    }
}

/// The `start` request's params: everything the host needs to open one session.
///
/// Lifted out of [`ClaudeHostAdapter::start`] so the frame can be asserted without a process.
fn start_frame(
    opts: &SpawnOptions,
    executable: &str,
    mcp_servers: serde_json::Map<String, serde_json::Value>,
    extra_args: Option<serde_json::Map<String, serde_json::Value>>,
) -> serde_json::Value {
    json!({
        "executable": executable,
        "cwd": opts.cwd,
        "env": opts.env,
        "model": opts.model,
        "permissionMode": launch_permission_mode(opts),
        "persistSession": opts.args.get("persistSession").and_then(serde_json::Value::as_bool),
        // Absent rather than empty: the SDK's `mcpServers` is optional and an empty object is
        // a different instruction from "use the defaults".
        "mcpServers": if mcp_servers.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::Object(mcp_servers)
        },
        /*
          The server whose calls the daemon gates itself (`SpawnOptions::daemon_tool_server`): the
          host allows its tools without asking, so a person is asked once, by CADRE, rather than
          twice. Absent for every session the daemon gave no such server.
        */
        "daemonToolServer": opts.daemon_tool_server,
        // The read-only tools of a server the daemon injected (`SpawnOptions::auto_allowed_tools`),
        // by server: the host lets them run without asking. Every other tool of that server asks
        // as the session's permission mode says.
        "autoAllowedTools": opts.auto_allowed_tools,
        // Plugin skills (`SpawnOptions::skills_dir`), which the host hands the SDK as a local plugin.
        // `null` for a session given none.
        "skillsDir": opts.skills_dir.as_ref().map(|dir| dir.to_string_lossy().into_owned()),
        /*
          The takeover trio, read from the untyped passthrough exactly as `claude_options` read
          them: a resume wins over a pin, and a fork is a resume that says so.
        */
        "resume": opts.arg_str("resume"),
        "forkSession": fork_requested(opts),
        /*
          **CADRE's own id for a fresh conversation (#1476)**, which the CLI then files the
          transcript under. Dropped in the port to the SDK host, so every chat's transcript got an id
          the daemon never learned: nothing linked the chat to it, discovery listed it a second time
          and history and a provider switch found no transcript. The host passes it only where the
          SDK accepts it — a fresh session or a fork, never beside a plain resume.
        */
        "sessionId": opts.arg_str("sessionId"),
        "resumeSessionAt": opts.arg_str("resumeSessionAt"),
        /*
          `args.cliArgs`, mapped to the SDK's `extraArgs` record by `cli_args`. `null` when the
          spawn carried no array. Reaching the SDK is the host's half (`packages/claude-host`),
          which no test in this crate exercises.
        */
        "extraArgs": extra_args.map_or(serde_json::Value::Null, serde_json::Value::Object),
    })
}

/// The `claude` build this driver's mapping was last evaluated against.
///
/// Carried into the status event so a machine reporting an unexpected version has something to
/// compare it to. It names the *vendor* build rather than any SDK version, because the protocol the
/// normalizer reads is the CLI's own — the SDK is a transport for it.
///
/// **`2.1.x` and not `crate::claude::wire::RECORDED_AGAINST`'s `2.1.218`, and the difference is the
/// point rather than an oversight.** That constant dates a *measurement*: the recorded fixtures and
/// the live test that produced them, both deleted in #1182. This line dates an *evaluation* — this
/// driver was exercised against the 2.1 line through the SDK, and no recording pins a patch version
/// of it. Reporting `2.1.218` here would copy a precision this driver does not have, which is the
/// overstatement the repo's conventions forbid. An independent review caught the two constants
/// sharing a name; they are named apart now so a reader cannot take one for the other.
const CLAUDE_EVALUATED_AGAINST: &str = "claude 2.1.x";

/// The `mcpServers` map the SDK should be given: the CLI's own for this directory, with the
/// session's laid over them.
///
/// Extracted from `claude_options`' inline merge rather than restated, because the two rules it
/// encodes were each measured: the session's entry wins a name **whole** (which is where
/// `--mcp-config` was found to sit against the CLI's files), and the ambient half is read by CADRE
/// rather than by the CLI, since `settingSources: []` stops the CLI reading the very settings files
/// that would carry it.
fn merge_mcp(opts: &SpawnOptions) -> serde_json::Map<String, serde_json::Value> {
    // Internal text-only planning must not start ambient MCP processes, even ones that only read.
    if opts.args.get("noTools") == Some(&json!(true)) {
        return serde_json::Map::new();
    }
    use crate::claude::ambient_mcp;

    let ambient = {
        let mut child_env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
        if opts.isolated_provider_account {
            child_env = cadre_adapter::provider_auth::without_auth(Vendor::Claude, child_env);
        }
        child_env.extend(opts.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        let home = ambient_mcp::ClaudeHome::from_env(&child_env);
        // Absolute, because the CLI's `projects` keys are: a relative `cwd` would match no entry
        // and read `.mcp.json` relative to the daemon rather than to the session.
        let cwd = std::path::Path::new(&opts.cwd);
        let cwd = if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            std::env::current_dir().map_or_else(|_| cwd.to_path_buf(), |dir| dir.join(cwd))
        };
        ambient_mcp::ambient_mcp_servers(
            &ambient_mcp::RealFiles,
            &home,
            &cwd,
            &child_env,
            cfg!(windows),
        )
        // `.servers`, not the whole `AmbientMcp`: the `skipped` half is a diagnosis for a person
        // and has nowhere to go on the wire. `claude_options` makes the same projection.
        .servers
    };

    let session: serde_json::Map<String, serde_json::Value> = opts
        .mcp_servers
        .iter()
        .map(|(name, config)| (name.clone(), json!(config)))
        .collect();
    ambient_mcp::merge_session_over(ambient, session)
}

/// The host child, as a [`Transport`].
///
/// **Not** the Codex one: that speaks newline-delimited JSON, and this speaks
/// `cadre_plugin_ipc`'s length-prefixed frames — the same framing `cadred` already uses to
/// supervise a plugin Node service. That is the only reason this type exists rather than a reuse
/// of `codex_app_server::adapter::ChildTransport`.
struct HostTransport {
    outbound: tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
    inbound: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>>,
    /// Shared with the two pump tasks, which is why it is an `Arc`: they record why they stopped
    /// and this reads it back for `Transport::failure`.
    failure: Arc<std::sync::Mutex<Option<String>>>,
    lifetime: cadre_adapter::child_lifetime::ChildLifetime,
    /// The stdout reader, aborted by `close`. Ending the inbound stream must not depend on the
    /// killed host's pipe reaching EOF: a descendant that inherited it would keep the reader - and
    /// with it the JSON-RPC handlers and the session's event stream - alive, and a daemon stopping
    /// that session would wait on it for ever.
    reader: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl std::fmt::Debug for HostTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostTransport")
    }
}

impl HostTransport {
    fn new(mut child: tokio::process::Child) -> Result<Self, AdapterError> {
        let stdin = child.stdin.take().ok_or_else(|| {
            AdapterError::Other("the Claude host was spawned without a stdin pipe".into())
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            AdapterError::Other("the Claude host was spawned without a stdout pipe".into())
        })?;
        let (outbound, mut outbound_rx) =
            tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
        let (inbound_tx, inbound_rx) = tokio::sync::mpsc::unbounded_channel();
        let failure = std::sync::Arc::new(std::sync::Mutex::new(None));

        let write_failure = std::sync::Arc::clone(&failure);
        tokio::spawn(async move {
            use cadre_plugin_ipc::{write_frame, Frame};
            let mut stdin = stdin;
            while let Some(message) = outbound_rx.recv().await {
                let frame = match Frame::encode(&message, Vec::new()) {
                    Ok(frame) => frame,
                    Err(err) => {
                        // A head over the ceiling is this side's bug, and it is reported rather
                        // than sent: a peer that received one would hang up on us.
                        *write_failure
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(format!("a frame could not be encoded: {err}"));
                        return;
                    }
                };
                if let Err(err) = write_frame(&mut stdin, &frame).await {
                    /*
                      **Recorded, not just returned from.** The old version dropped out of the loop
                      silently, so `Transport::failure()` stayed `None` and every pending request
                      rejected with the generic "transport closed" — losing the reason, which is the
                      whole point of `failure()` existing. And with the write half dead and the read
                      half alive, a caller could keep sending: each `send` discards its channel-send
                      error, so it looked accepted. (Raised by an independent review.)
                    */
                    *write_failure
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(format!("the Claude host could not be written to: {err}"));
                    return;
                }
            }
        });

        let read_failure = std::sync::Arc::clone(&failure);
        let reader = tokio::spawn(async move {
            let mut stdout = stdout;
            loop {
                match cadre_plugin_ipc::read_frame(&mut stdout).await {
                    Ok(Some(frame)) => match frame.decode::<serde_json::Value>() {
                        Ok(value) => {
                            if inbound_tx.send(value).is_err() {
                                return;
                            }
                        }
                        // A head that is not JSON is ignored: one odd frame must not end a session
                        // whose other frames are fine. The same rule the Codex transport applies to
                        // a non-JSON line.
                        Err(_) => continue,
                    },
                    // The child closed its stdout: the session is over.
                    Ok(None) => {
                        *read_failure
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some("the Claude host exited".to_string());
                        return;
                    }
                    Err(err) => {
                        *read_failure
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(format!("the Claude host could not be read: {err}"));
                        return;
                    }
                }
            }
        });

        Ok(Self {
            outbound,
            inbound: tokio::sync::Mutex::new(inbound_rx),
            failure,
            lifetime: cadre_adapter::child_lifetime::ChildLifetime::new(child),
            reader: std::sync::Mutex::new(Some(reader)),
        })
    }
}

#[async_trait]
impl Transport for HostTransport {
    fn send(&self, message: &serde_json::Value) {
        let _ = self.outbound.send(message.clone());
    }

    async fn recv(&self) -> Option<serde_json::Value> {
        self.inbound.lock().await.recv().await
    }

    fn failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn wait_for_exit(&self) -> Result<(), String> {
        self.lifetime.wait().await
    }

    fn close(&self) {
        self.lifetime.close();
        if let Some(reader) = self
            .reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            // Frames already read are already queued and still delivered; only the wait for more
            // ends. See `reader`.
            reader.abort();
        }
    }
}

/// Kept so the unused-import check does not fire on a type the handlers need by name.
#[allow(dead_code)]
type Handlers = ClientHandlers;

#[cfg(test)]
mod tests {
    use super::*;
    use cadre_protocol::generated::McpServerConfigStdio;

    fn opts_with_mcp(names: &[&str]) -> SpawnOptions {
        let mut opts = SpawnOptions::new(".");
        for name in names {
            opts.mcp_servers.insert(
                (*name).to_string(),
                cadre_protocol::generated::McpServerConfig::Stdio(McpServerConfigStdio {
                    args: None,
                    command: "node".to_string(),
                    env: None,
                    r#type: None,
                }),
            );
        }
        opts
    }

    /// **The regression this test exists for.** The first cut of this driver passed no
    /// `mcpServers` at all, so a session silently had fewer servers than the caller asked for —
    /// which reads to a person as "that server failed" rather than as a driver that dropped it.
    ///
    /// Asserted as *containment* rather than equality because the ambient half reads this machine's
    /// real Claude configuration, which a test must not depend on: whatever it finds, every server
    /// the caller named must survive the merge.
    #[test]
    fn every_session_mcp_server_reaches_the_start_frame() {
        let merged = merge_mcp(&opts_with_mcp(&["weather", "docs"]));
        assert!(
            merged.contains_key("weather") && merged.contains_key("docs"),
            "the caller's servers must survive the ambient merge, got {:?}",
            merged.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_tool_free_internal_turn_has_no_explicit_or_ambient_mcp_servers() {
        let mut opts = opts_with_mcp(&["weather", "docs"]);
        opts.args.insert("noTools".into(), serde_json::json!(true));
        assert!(merge_mcp(&opts).is_empty());
        let frame = start_frame(&opts, "claude", merge_mcp(&opts), None);
        assert!(frame["mcpServers"].is_null());
        opts.args
            .insert("persistSession".into(), serde_json::json!(false));
        let frame = start_frame(&opts, "claude", merge_mcp(&opts), None);
        assert_eq!(frame["persistSession"], false);
    }

    /// The session's entry wins a name whole — `claude_options` records the measurement, and this
    /// is the half a naive `extend` in the wrong direction would lose.
    #[test]
    fn a_session_server_overrides_an_ambient_one_of_the_same_name() {
        use crate::claude::ambient_mcp::merge_session_over;
        use serde_json::json;

        let ambient =
            serde_json::Map::from_iter([("weather".to_string(), json!({ "command": "old" }))]);
        let session =
            serde_json::Map::from_iter([("weather".to_string(), json!({ "command": "new" }))]);
        assert_eq!(
            merge_session_over(ambient, session)["weather"]["command"],
            "new"
        );
    }

    /// The server the daemon gates itself reaches the host by name, so the host can allow its tools
    /// without asking twice; a session with none sends `null`, which the host reads as "ask".
    #[test]
    fn the_daemons_gated_server_reaches_the_start_frame() {
        let mut opts = SpawnOptions::new(".");
        let plain = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(plain["daemonToolServer"], serde_json::Value::Null);
        opts.daemon_tool_server = Some("cadre".into());
        let gated = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(gated["daemonToolServer"], "cadre");
    }

    /// **No-approval mode launches the CLI in its own bypass (#1417)**, so it never asks. Before,
    /// the frame carried no mode and CADRE's gate approved each request, two chat rows per tool call.
    #[test]
    fn no_approval_mode_reaches_the_start_frame_as_bypass_permissions() {
        let mut opts = SpawnOptions::new(".");
        let asking = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(asking["permissionMode"], serde_json::Value::Null);
        opts.bypass_approvals = true;
        let bypassing = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(bypassing["permissionMode"], "bypassPermissions");
        // A vendor mode the daemon named still wins: it is never both.
        opts.permission_mode = Some("plan".into());
        let planning = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(planning["permissionMode"], "plan");
    }

    /// The read-only tools of a server the daemon injected reach the host by server, so it can
    /// allow them unasked; a session given none sends an empty map, which allows nothing.
    #[test]
    fn auto_allowed_tools_reach_the_start_frame() {
        let mut opts = SpawnOptions::new(".");
        let plain = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(plain["autoAllowedTools"], serde_json::json!({}));
        opts.auto_allowed_tools.insert(
            "cua".into(),
            cadre_adapter::AutoAllow {
                tools: vec!["list_apps".into()],
                unless_args: vec!["prompt".into()],
            },
        );
        let given = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(
            given["autoAllowedTools"],
            serde_json::json!({ "cua": { "tools": ["list_apps"], "unlessArgs": ["prompt"] } })
        );
    }

    /// **Every key of the start frame is forwarded by the host**, which hands `Session#start` each
    /// field by name (`packages/claude-host/src/start-args.mjs`). A key added here and not there is
    /// dropped one layer below the code that produced it -- `mcpServers` once was, and so was
    /// `autoAllowedTools`, found only by a live session asking for a screenshot it should have taken
    /// unasked. This holds the key list equal to the frame; the host's `start-args.test.mjs` runs
    /// the real forwarding over the same list.
    #[test]
    fn host_mjs_forwards_every_key_of_the_start_frame() {
        let listed = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/claude-host/test/fixtures/start-frame-keys.json");
        let listed: Vec<String> = serde_json::from_str(
            &std::fs::read_to_string(&listed).expect("the key list is in the checkout"),
        )
        .expect("a JSON array of strings");
        let frame = start_frame(
            &SpawnOptions::new("."),
            "claude",
            serde_json::Map::new(),
            None,
        );
        let mut keys: Vec<String> = frame
            .as_object()
            .expect("an object")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        assert_eq!(
            keys, listed,
            "start-frame-keys.json must list exactly the keys start_frame sends"
        );
    }

    /// **#1476: the daemon's id reaches the host**, so the CLI names the transcript after the chat.
    /// Dropped in the port to the SDK, which is why no chat could ever find its own transcript.
    #[test]
    fn the_daemons_session_id_reaches_the_start_frame() {
        let mut opts = SpawnOptions::new(".");
        let plain = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(plain["sessionId"], serde_json::Value::Null);
        opts.args.insert("sessionId".into(), json!("s-1"));
        let named = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(named["sessionId"], "s-1");
    }

    /// Which id the transcript will carry, before the CLI confirms it: the named one for a fresh
    /// session or a fork, the resumed one for a plain resume.
    #[test]
    fn the_expected_native_id_follows_resume_and_fork() {
        let mut opts = SpawnOptions::new(".");
        assert_eq!(expected_native_id(&opts), None);
        opts.args.insert("sessionId".into(), json!("s-1"));
        assert_eq!(expected_native_id(&opts).as_deref(), Some("s-1"));
        opts.args.insert("resume".into(), json!("r-1"));
        assert_eq!(expected_native_id(&opts).as_deref(), Some("r-1"));
        opts.args.insert("forkSession".into(), json!(true));
        assert_eq!(expected_native_id(&opts).as_deref(), Some("s-1"));
        // The boolean the daemon sends is a fork on the wire too, not a plain resume.
        let frame = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(frame["forkSession"], true);
        opts.args.remove("sessionId");
        assert_eq!(expected_native_id(&opts), None);
    }

    /// Plugin skills reach the host as a directory, and a session given none sends `null`.
    #[test]
    fn the_skills_dir_reaches_the_start_frame() {
        let mut opts = SpawnOptions::new(".");
        let plain = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(plain["skillsDir"], serde_json::Value::Null);
        opts.skills_dir = Some(std::path::PathBuf::from("/state/agent-skills/abc"));
        let given = start_frame(&opts, "claude", serde_json::Map::new(), None);
        assert_eq!(given["skillsDir"], "/state/agent-skills/abc");
    }

    /// `cliArgs` reaches the start frame as the SDK's `extraArgs` record.
    #[test]
    fn cli_args_reach_the_start_frame_as_extra_args() {
        let mut opts = SpawnOptions::new(".");
        opts.args
            .insert("cliArgs".into(), json!(["--verbose", "--model", "-x"]));
        let extra = super::super::cli_args::extra_args_for_spawn(&opts.args).expect("mappable");
        let frame = start_frame(&opts, "claude", serde_json::Map::new(), extra);
        assert_eq!(
            frame["extraArgs"],
            json!({ "verbose": null, "model": "-x" })
        );

        // No `cliArgs`: the key is `null`, not an empty record.
        let frame = start_frame(
            &SpawnOptions::new("."),
            "claude",
            serde_json::Map::new(),
            None,
        );
        assert_eq!(frame["extraArgs"], serde_json::Value::Null);
    }

    /// **The whole spawn is refused, and before anything runs.** The Node resolver counts its
    /// calls: a refusal that came after it would have spawned a host for a request that was wrong
    /// from the start.
    #[tokio::test]
    async fn an_unmappable_cli_arg_refuses_the_spawn_before_a_host_starts() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&asked);
        let node: NodeResolver = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            Err("no node in this test".to_string())
        });
        let adapter =
            ClaudeHostAdapter::new("/nonexistent/host.mjs", node).with_executable("claude");
        let mut opts = SpawnOptions::new(".");
        opts.args.insert(
            "cliArgs".into(),
            json!(["--add-dir", "a", "--add-dir", "b"]),
        );
        let Err(err) = adapter.start(opts).await else {
            panic!("a repeated flag must refuse the spawn");
        };
        assert!(matches!(err, AdapterError::BadRequest(_)), "{err:?}");
        assert!(err.to_string().contains("--add-dir"), "{err}");
        assert_eq!(asked.load(Ordering::SeqCst), 0, "a host was started");
    }

    /// **An empty `cwd` inherits the daemon's directory rather than failing the spawn.**
    /// `SpawnOptions::default().cwd` is `""`, and `current_dir("")` is an outright spawn failure.
    /// The "Node" here is this test binary, asked only to `--list` its tests: any executable that
    /// starts and exits will do, and this one exists on every platform the suite runs on.
    #[tokio::test]
    async fn an_empty_cwd_inherits_rather_than_failing_the_spawn() {
        let exe = std::env::current_exe().expect("the test binary");
        let node: NodeResolver = Arc::new(move || Ok(exe.clone()));
        let adapter = ClaudeHostAdapter::new("--list", node);
        let mut opts = SpawnOptions::new(".");
        opts.cwd = String::new();
        let mut child = adapter
            .spawn_host(&opts)
            .expect("an empty cwd must not fail the spawn");
        /*
          **Killed, not awaited.** The spawn succeeding is the whole assertion. `spawn_host` pipes
          stdout and nothing here reads it, so waiting would deadlock as soon as `--list` outgrew the
          pipe buffer — about 25 KB today against 64 KB on Linux, and it grows with every test.
          Raised by an independent review.
        */
        let _ = child.kill().await;
    }

    #[test]
    fn a_managed_host_script_is_readable_without_granting_its_state_directory() {
        const CHILD: &str = "CADRE_MANAGED_HOST_TEST_CHILD";
        const CHECKED: &str = "managed host policy assertions completed";
        let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        if std::env::var_os(CHILD).is_none() {
            let fixture = tempfile::tempdir().unwrap();
            let home = fixture.path().join("home");
            std::fs::create_dir_all(home.join(".cadre")).unwrap();
            // Exercise canonicalization without changing the test runner's shared environment.
            let output = cadre_process::command(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "claude_host::adapter::tests::a_managed_host_script_is_readable_without_granting_its_state_directory",
                    "--nocapture",
                ])
                .env(home_var, home.join("..").join("home"))
                .env_remove("CADRE_CONFIG_DIR")
                .env(CHILD, "1")
                .output()
                .expect("managed host policy test subprocess");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains(CHECKED),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let home = std::env::var_os(home_var).unwrap();
        let state = PathBuf::from(home).join(".cadre");
        let host = state.join("managed/claude-host/host.mjs");
        let adapter = ClaudeHostAdapter::new(&host, Arc::new(|| Err("unused".into())));
        let policy = adapter.sandbox_policy(&SpawnOptions::new("."));
        let state = state.canonicalize().expect("state fixture");
        let matches_state = |path: &PathBuf| path.canonicalize().is_ok_and(|path| path == state);
        assert!(policy.allow_read.contains(&host));
        assert!(!policy.allow_read.iter().any(matches_state));
        assert!(policy.deny_read.iter().any(matches_state));
        println!("{CHECKED}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn isolated_account_spawn_removes_inherited_auth_before_the_node_host() {
        const CHILD: &str = "CADRE_ACCOUNT_ENV_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = cadre_process::command(std::env::current_exe().expect("test binary"))
                .args(["--exact", "claude_host::adapter::tests::isolated_account_spawn_removes_inherited_auth_before_the_node_host", "--nocapture"])
                .env_clear().env(CHILD, "1").env("PATH", "/usr/bin:/bin")
                .env("ANTHROPIC_API_KEY", "synthetic-ambient-key")
                .env("ANTHROPIC_BASE_URL", "https://synthetic.invalid")
                .env("CLAUDE_CODE_USE_BEDROCK", "1")
                .output().expect("subprocess");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return;
        }
        let dir = tempfile::tempdir().expect("scratch");
        let script = dir.path().join("host.sh");
        std::fs::write(&script, "env\n").expect("script");
        let adapter = ClaudeHostAdapter::new(script, Arc::new(|| Ok("/bin/sh".into())));
        let mut opts = SpawnOptions::new(dir.path().to_string_lossy());
        opts.isolated_provider_account = true;
        opts.env
            .insert("CLAUDE_CONFIG_DIR".into(), "/synthetic/managed-home".into());
        let output = adapter
            .spawn_host(&opts)
            .expect("host")
            .wait_with_output()
            .await
            .expect("output");
        let env = String::from_utf8(output.stdout).expect("UTF-8");
        assert!(output.status.success());
        assert!(env.contains("CLAUDE_CONFIG_DIR=/synthetic/managed-home"));
        assert!(env.contains("PATH=/usr/bin:/bin"));
        for key in [
            "ANTHROPIC_API_KEY=",
            "ANTHROPIC_BASE_URL=",
            "CLAUDE_CODE_USE_BEDROCK=",
        ] {
            assert!(
                !env.contains(key),
                "inherited auth selector survived: {key}"
            );
        }
    }

    /// **`close` ends the inbound stream even while a descendant holds the host's stdout.**
    ///
    /// Killing the host only reaches EOF if nothing else has the pipe open. A child the host left
    /// running in the background inherits it, the reader then waits for ever, and so does a daemon
    /// stopping that session - its event stream is held open by the handlers this stream feeds.
    #[cfg(unix)]
    #[tokio::test]
    async fn close_ends_the_stream_even_when_a_descendant_holds_stdout() {
        let child = cadre_process::tokio_command("sh")
            .args(["-c", "sleep 30 & exec sleep 30"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("sh");
        let transport = HostTransport::new(child).expect("a transport");
        // Long enough for `sh` to have started the background child that inherits the pipe.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        transport.close();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), transport.recv()).await;
        assert!(
            matches!(ended, Ok(None)),
            "the inbound stream outlived close() because a descendant held the pipe"
        );
    }

    /// **A write that fails says why.** The writer used to drop out of its loop silently, so
    /// `failure()` stayed `None` and every pending request rejected with a generic "closed".
    /// A child that closes its stdin and keeps stdout open isolates the write half.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_write_to_the_host_is_recorded() {
        let child = cadre_process::tokio_command("sh")
            .args(["-c", "exec 0<&-; sleep 10"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("sh");
        let transport = HostTransport::new(child).expect("a transport");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while transport.failure().is_none() && tokio::time::Instant::now() < deadline {
            transport.send(&json!({ "jsonrpc": "2.0", "method": "probe" }));
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let failure = transport
            .failure()
            .expect("the write failure must be recorded");
        assert!(failure.contains("could not be written"), "{failure}");
        transport.close();
    }

    /// A caller with no servers still gets whatever the CLI has for this directory — those are not
    /// CADRE's to discard, and `settingSources: []` is exactly why CADRE reads them itself.
    #[test]
    fn an_empty_session_still_merges_the_ambient_layer() {
        // Whatever this machine has: the merge must not panic, and must not invent a name.
        let merged = merge_mcp(&SpawnOptions::new("."));
        assert!(merged.keys().all(|name| !name.is_empty()));
    }
}
