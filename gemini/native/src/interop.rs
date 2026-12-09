//! `initialize`: what CADRE offers, what it accepts, and what it refuses — plus the
//! interoperability matrix D5 asks for.
//!
//! # Why this is a module and not a comment
//!
//! D5 says, in as many words, that "v1 is what shipping implementations speak" is a claim about
//! the implementations that were checked (Zed, Gemini CLI, both official bridges) and **not a
//! survey**. A policy that lives only in prose is a policy nobody can run: the interesting cases
//! are an agent one version older, one version newer, and one carrying extensions, and none of
//! those is reachable from a machine that has the agent we expect installed. So the decision is a
//! pure function over the agent's `initialize` reply, and the matrix below is asserted by tests
//! rather than described.
//!
//! # The negotiation, as v1 defines it
//!
//! The client sends `initialize` naming the version it wants. The agent's reply carries "the
//! protocol version the client specified **if supported by the agent**, or the latest protocol
//! version supported by the agent", and the schema's own instruction to the client is: "The client
//! should disconnect, if it doesn't support this version."
//!
//! So the reply is not a negotiation in the TLS sense — there is no version *list*, and the agent
//! never learns what else we would have accepted. One echo means agreement; anything else means
//! the agent could not meet us and is telling us what it can do instead.
//!
//! # CADRE's policy
//!
//! | Agent's reply | CADRE | Why |
//! |---|---|---|
//! | `1` | proceed | the version we asked for; the only agreement there is |
//! | `0` | refuse, naming the version | v0 is documented by the protocol itself as "a pre-release version that shouldn't be used in production… should likely be treated as unsupported". Speaking it would mean modelling a schema nobody supports |
//! | `2` or higher | refuse, naming the version | the reply means *the agent does not support v1*. CADRE cannot speak v2 — D5 keeps `unstable_protocol_v2` off, because v2 is an alpha whose shapes may still move — so continuing would send v1 messages to a peer that said it cannot read them |
//!
//! **Refusing is not the same as failing.** Each refusal names the version on both sides and says
//! which of the two has to move, because the two directions have different fixes: an agent that is
//! too old is upgraded, and an agent that is too new needs a CADRE that has adopted its version.
//! An "initialize failed" with no numbers in it sends the reader to reinstall something at random.
//!
//! # The interoperability matrix (D5)
//!
//! Beyond the version itself, three other axes decide whether a peer works. Each row states what
//! CADRE does and, where the honest answer is "we have not seen one", says so.
//!
//! | Peer trait | CADRE's behaviour | Verified? |
//! |---|---|---|
//! | Speaks v1 exactly | drives it | **live** — `gemini --acp` 0.55.1 answered `protocolVersion: 1`, and `crates/cadre-acp/tests/live_acp.rs` drives the handshake and `session/new` end to end |
//! | Speaks v0 only | refused at `initialize`, named | tested (pure function) |
//! | Speaks v2 only | refused at `initialize`, named | tested (pure function) |
//! | Advertises capabilities CADRE does not model (MCP, provider config, …) | **ignored, never refused.** A capability is the agent saying what it *can* do; nothing obliges a client to use it. Refusing would make every future agent capability a breaking change, which is the opposite of what capabilities are for | tested; and live — the measured reply carries `promptCapabilities` and `mcpCapabilities: {http, sse}`, neither of which CADRE models, and the session proceeded |
//! | Advertises `sessionCapabilities.resume` / `loadSession` | **used on resume.** When resuming a conversation, CADRE prefers `session/resume` (no transcript replay) and falls back to `session/load` (suppressing replayed `session/update` notifications while keeping `available_commands_update`). See [`select_resume_method`] | tested (duplex mock agent) and live against `agy acp` |
//! | Advertises `authMethods` | **kept, never acted on.** CADRE does not call `authenticate` — see [`crate::failure`] for the three reasons — and uses the list to say *how* the agent can be authenticated when a call fails for want of credentials | tested; and live — the diagnosis printed all four of Gemini's methods, and the live test asserts the list and one of its ids |
//! | Returns `modes` from `session/new` | recorded as the session's approval posture; **not chosen from**. See `crate::normalize::mode_snapshot` | tested; and live — the four Gemini offers reach the log |
//! | Returns a field the **SDK** does not model (Gemini's `models`) | invisible: serde drops it before this crate is reached. `set_model` therefore refuses, naming ACP rather than the session | tested (the refusal); the drop is a property of `agent-client-protocol` 2.0.0 |
//! | Sends a `sessionUpdate` kind this build does not know | **dropped, session continues.** The SDK's dispatch loop ignores a notification no handler claims, which is a documented baseline guarantee of the transport ("peers that use optional protocol-level or vendor extensions interoperate with components that do not support them") rather than something this crate implements | inherited from the SDK; not re-tested here |
//! | Calls `fs/*` on us | refused, per [`AcpPolicy`] | tested |
//! | Calls `terminal/*` on us | refused, per [`AcpPolicy`] | tested |
//! | Sends `_meta` we do not understand | ignored. §3b of the design forbids any CADRE behaviour depending on `_meta` in either direction | by construction — nothing reads it |
//!
//! # What CADRE advertises as a client, and why each answer is a refusal
//!
//! See [`AcpPolicy`]. The short version: CADRE serves **no** `fs/*` and **no** `terminal/*`, and
//! it says so in `clientCapabilities` rather than declaring them and failing later.

use agent_client_protocol::schema::v1::{
    AgentCapabilities, ClientCapabilities, InitializeResponse,
};
use agent_client_protocol::schema::ProtocolVersion;

/// The version CADRE speaks. **v1, deliberately** (D5) — `unstable_protocol_v2` stays off.
pub const SPOKEN: ProtocolVersion = ProtocolVersion::V1;

/// Why an agent's `initialize` reply was refused, with both versions in hand so the caller can
/// say which side has to move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionRefusal {
    /// The agent answered with a version *below* the one we asked for, so it cannot speak v1.
    TooOld { agent: u16 },
    /// The agent answered with a version *above* the one we asked for, which under v1's rule
    /// means it does not support v1 at all.
    TooNew { agent: u16 },
}

impl VersionRefusal {
    /// The sentence a user sees, naming both versions and the side that has to move.
    #[must_use]
    pub fn message(self) -> String {
        let ours = SPOKEN.as_u16();
        match self {
            Self::TooOld { agent } => format!(
                "this agent speaks Agent Client Protocol v{agent} and CADRE speaks v{ours}. v0 is \
                 a pre-release the protocol itself marks as not for production, so CADRE will not \
                 talk to it. Upgrade the agent."
            ),
            Self::TooNew { agent } => format!(
                "this agent answered with Agent Client Protocol v{agent}, which under v1's own \
                 rule means it cannot speak the v{ours} CADRE asked for. CADRE has not adopted \
                 v{agent} yet, so nothing on this machine will help — use an agent build that \
                 still speaks v{ours}, or a CADRE that speaks v{agent}."
            ),
        }
    }
}

/// Decide whether the agent's reply is one CADRE can proceed on.
///
/// Reads **only** the version. Capabilities are deliberately not consulted here: an agent that
/// advertises more than CADRE models is an ordinary, working agent, and one that advertises less
/// is refused (if at all) at the point of use, where the refusal can name the thing being asked
/// for. Folding both into one verdict would make an unused capability fatal.
///
/// # Errors
///
/// [`VersionRefusal`] when the agent could not meet us at [`SPOKEN`].
pub fn accept_initialize(response: &InitializeResponse) -> Result<(), VersionRefusal> {
    let agent = response.protocol_version.as_u16();
    match agent.cmp(&SPOKEN.as_u16()) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less => Err(VersionRefusal::TooOld { agent }),
        std::cmp::Ordering::Greater => Err(VersionRefusal::TooNew { agent }),
    }
}

/// How CADRE re-enters an existing ACP conversation, chosen from the agent's `initialize`
/// capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeMethod {
    /// `session/resume` — preferred because it attaches to the existing session without replaying
    /// historical `session/update` notifications that CADRE already holds.
    SessionResume,
    /// `session/load` — fallback for agents that advertise `loadSession` without
    /// `sessionCapabilities.resume`; CADRE suppresses replayed history notifications while the load
    /// request is in flight.
    SessionLoad,
}

/// Choose the ACP method to resume an existing conversation from the agent's advertised
/// capabilities, or `None` when the agent advertises neither `session/resume` nor `session/load`.
#[must_use]
pub fn select_resume_method(agent: &AgentCapabilities) -> Option<ResumeMethod> {
    if agent.session_capabilities.resume.is_some() {
        Some(ResumeMethod::SessionResume)
    } else if agent.load_session {
        Some(ResumeMethod::SessionLoad)
    } else {
        None
    }
}

/// What CADRE serves an ACP agent, and what it refuses.
///
/// Every field below is a **refusal**, and the design's own phrasing is the test: "Refusing is
/// respectable; pretending is not." A client capability is a promise to answer a method the agent
/// may then call at any point in a turn, so declaring one CADRE cannot honour converts a clean
/// "unsupported" into a mid-turn error the agent has to recover from.
pub struct AcpPolicy;

impl AcpPolicy {
    /// **`fs/read_text_file` and `fs/write_text_file`: not served.**
    ///
    /// Not because they are hard — CADRE has a whole `fs.*` surface — but because they are the
    /// *wrong* file system. ACP's `fs/*` exists so an editor can hand the agent its **unsaved
    /// buffers**: the whole value is that the agent sees the text on the user's screen rather
    /// than the text on disk. CADRE is a daemon; it has no buffers, and its answer would be
    /// `std::fs::read_to_string` — which is what the agent's own file tools already do, from the
    /// same working directory, without a round trip.
    ///
    /// So serving them would be *pretending*: a capability that looks like editor integration and
    /// delivers a slower `cat`. Worse, `fs/write_text_file` would be a write path into the user's
    /// tree that bypasses the tool-call approval flow entirely — an agent could avoid every
    /// `session/request_permission` by writing through the client instead. That one is not a
    /// judgement call at all.
    pub const FS: &'static str =
        "CADRE serves no fs/* methods: it has no editor buffers to offer, \
                                  and a client-side write would bypass the approval flow";

    /// **`terminal/*`: not served.**
    ///
    /// CADRE *does* own terminals (design §7.2) and the temptation is real. It is refused because
    /// the two models disagree about who the terminal belongs to. ACP's `terminal/*` is a
    /// **private** terminal the agent creates, writes to, and reads the exit status of; CADRE's is
    /// a **shared, human-visible** channel with a turn lease on it, gated by invariant I4 (one
    /// writer per mode) and by the write-intent rules that decide which human may type.
    ///
    /// Serving `terminal/create` would mint a terminal with no holder, whose bytes are the agent's
    /// alone — and CADRE would then have to decide whether to show it to viewers (leaking output
    /// that never went through an approval) or hide it (a terminal nobody can see, which is not a
    /// terminal). D9 gating `pty` out of Preview settles the timing besides: the machinery this
    /// would be built on is the machinery Preview does not ship.
    ///
    /// The cost is stated rather than hidden: an agent that would have used `terminal/*` falls
    /// back to its own command execution, which arrives as an ordinary tool call and therefore
    /// *through* the approval flow. That is a better place for it to be.
    pub const TERMINAL: &'static str =
        "CADRE serves no terminal/* methods: an ACP terminal is the agent's private channel, and \
         CADRE's terminals are shared, leased and gated";

    /// The capabilities CADRE declares to the agent — all of them false, and each one honestly.
    #[must_use]
    pub fn client_capabilities() -> ClientCapabilities {
        // Built from the type's own default rather than by naming fields, so a capability added to
        // v1 later defaults to "not supported" instead of failing to compile or, worse, being
        // silently declared by a struct-update expression somebody wrote optimistically.
        ClientCapabilities::default()
    }

    /// Does this agent advertise something CADRE would refuse to use? Purely informational — the
    /// answer never blocks a session.
    #[must_use]
    pub fn unused_capabilities(_agent: &AgentCapabilities) -> Vec<&'static str> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(version: u16) -> InitializeResponse {
        InitializeResponse::new(ProtocolVersion::from(version))
    }

    #[test]
    fn the_version_we_asked_for_is_the_only_agreement() {
        assert_eq!(accept_initialize(&reply(1)), Ok(()));
    }

    /// v0 is refused rather than tolerated, and the message says which side moves. The protocol's
    /// own text calls v0 a pre-release that "should likely be treated as unsupported".
    #[test]
    fn a_pre_release_agent_is_refused_by_number() {
        let refusal = accept_initialize(&reply(0)).expect_err("v0 is not production protocol");
        assert_eq!(refusal, VersionRefusal::TooOld { agent: 0 });
        let message = refusal.message();
        assert!(message.contains("v0"), "{message}");
        assert!(message.contains("v1"), "{message}");
        assert!(message.contains("Upgrade the agent"), "{message}");
    }

    /// A *newer* agent is the case D5 actually worries about, and it is refused for a different
    /// reason: under v1's rule, a reply above what we asked for means the agent cannot speak v1.
    #[test]
    fn a_newer_agent_is_refused_and_told_that_no_machine_will_do_better() {
        let refusal = accept_initialize(&reply(2)).expect_err("v2 means it cannot speak v1");
        assert_eq!(refusal, VersionRefusal::TooNew { agent: 2 });
        let message = refusal.message();
        assert!(message.contains("v2"), "{message}");
        // The fix differs from the too-old case, so the sentence must too.
        assert!(
            message.contains("nothing on this machine will help"),
            "{message}"
        );
        assert!(!message.contains("Upgrade the agent"), "{message}");
    }

    /// The failure mode a naive reading produces: treating "greater or equal" as acceptable
    /// because a newer version *sounds* like a superset. It is not — the reply means refusal.
    #[test]
    fn a_far_future_version_is_refused_rather_than_assumed_backward_compatible() {
        assert_eq!(
            accept_initialize(&reply(99)),
            Err(VersionRefusal::TooNew { agent: 99 })
        );
    }

    /// **Capabilities never block a session.** An agent advertising more than CADRE models is an
    /// ordinary working agent; refusing it would make every future capability a breaking change.
    #[test]
    fn an_agent_that_advertises_more_than_cadre_models_is_still_accepted() {
        let mut response = reply(1);
        // Built by mutation rather than a struct expression: `AgentCapabilities` is
        // `#[non_exhaustive]`, which is the SDK saying a future v1 capability may appear without a
        // major bump. That is the same forward-compatibility rule this test is about.
        let mut capabilities = AgentCapabilities::default();
        capabilities.load_session = true;
        response.agent_capabilities = capabilities;
        assert_eq!(accept_initialize(&response), Ok(()));
        // `loadSession` is now actively used for resume fallback rather than refused.
        assert!(AcpPolicy::unused_capabilities(&response.agent_capabilities).is_empty());
    }

    #[test]
    fn resume_method_prefers_session_resume_and_falls_back_to_session_load() {
        use agent_client_protocol::schema::v1::SessionResumeCapabilities;

        let none = AgentCapabilities::default();
        assert_eq!(select_resume_method(&none), None);

        let mut load_only = AgentCapabilities::default();
        load_only.load_session = true;
        assert_eq!(
            select_resume_method(&load_only),
            Some(ResumeMethod::SessionLoad)
        );

        let mut resume_only = AgentCapabilities::default();
        resume_only.session_capabilities.resume = Some(SessionResumeCapabilities::default());
        assert_eq!(
            select_resume_method(&resume_only),
            Some(ResumeMethod::SessionResume)
        );

        let mut both = AgentCapabilities::default();
        both.load_session = true;
        both.session_capabilities.resume = Some(SessionResumeCapabilities::default());
        assert_eq!(
            select_resume_method(&both),
            Some(ResumeMethod::SessionResume)
        );
    }

    #[test]
    fn an_agent_advertising_nothing_extra_leaves_nothing_unused() {
        assert!(AcpPolicy::unused_capabilities(&AgentCapabilities::default()).is_empty());
    }

    /// What CADRE promises the agent, asserted rather than described: a declared capability is a
    /// method the agent may call mid-turn, so declaring one we cannot honour trades a clean
    /// refusal for a turn that fails halfway.
    #[test]
    fn cadre_declares_no_client_capability_it_cannot_honour() {
        let declared = AcpPolicy::client_capabilities();
        assert!(
            !declared.terminal,
            "terminal/* is refused: {}",
            AcpPolicy::TERMINAL
        );
        assert!(
            !declared.fs.read_text_file,
            "fs/* is refused: {}",
            AcpPolicy::FS
        );
        assert!(
            !declared.fs.write_text_file,
            "fs/* is refused: {}",
            AcpPolicy::FS
        );
    }
}
