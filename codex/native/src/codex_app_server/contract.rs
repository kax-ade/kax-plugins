//! Every `codex app-server` method this crate touches, and every field of it CADRE reads or
//! writes — declared, so a machine can check the declaration against the vendor's own schema.
//!
//! # Why a second contract module
//!
//! [`cadre_adapter::claude::wire`] made the case at length for a protocol that is *undocumented*: a
//! `CONTRACT` list, a fixture corpus, and a live test, because there is no authority to compare
//! against. (The corpus and both tests were deleted with `crates/cadre-claude-sdk` in #1182; that
//! module's docs say what is left.) Codex is the easier problem and deserves the stronger
//! mechanism, because it ships one: `codex app-server generate-json-schema` emits ~39 files
//! describing the whole protocol. So this module keeps `wire.rs`'s vocabulary — [`Provenance`],
//! "recorded against", drift as a value rather than an error — and swaps its weakest link. Where
//! `wire.rs` compared our parser against a frozen *recording of bytes*, this compares our claims
//! against the vendor's *own description of the schema*.
//!
//! Three mechanisms again, doing three different jobs:
//!
//! 1. **[`CONTRACT`]** — what CADRE claims about the protocol: which methods it speaks, in which
//!    direction, and which field paths it depends on.
//! 2. **The snapshot** (`tests/fixtures/codex-schema/snapshot.json`) — [`CONTRACT`]'s claims
//!    evaluated against a real `generate-json-schema` run, checked in. `tests/codex_contract.rs`
//!    re-evaluates [`CONTRACT`] against it on every `cargo test`, with **no `codex` installed**.
//!    This is the CI gate. It cannot detect vendor drift — a frozen file never changes — but it
//!    does catch us editing the model without evidence, and it catches a fix landing without its
//!    [`KNOWN_DIVERGENCES`] entry being removed.
//! 3. **`tests/codex_contract.rs::the_installed_codex_still_matches_the_snapshot`** — `#[ignore]`d,
//!    runs the real generator, and is **the only thing here that can notice the vendor moving.**
//!    Say that out loud rather than letting a green suite imply more than it proves. It is
//!    `#[ignore]`d because it needs a `codex` install, *not* because nothing runs it:
//!    `.github/workflows/vendor-drift.yml` runs it weekly against `@openai/codex@latest`. So a green
//!    `cargo test` still proves only mechanism 2, and the answer to "has the vendor moved" now has
//!    somewhere to arrive from without a human remembering to ask.
//!
//! # The six parameters §6 of the design left open
//!
//! Spec A is "not implementable" until each of these is settled, so each is settled here rather
//! than left to the reader of the code.
//!
//! 1. **The pinned Codex version, and how CI obtains it.** [`RECORDED_AGAINST`] —
//!    `codex-cli 0.173.0`. Recorded on 0.162.1 for `thread/attachmentOwner/list` and
//!    `thread/prediction/updated`, two methods CADRE does not model (#1217), again for the
//!    policy fields and methods no-approval mode uses (#1417), and for `turn/steer`'s
//!    params (#1443); re-recorded on 0.164.0 for `feedback/save` and
//!    `thread/readState/changed`, two more it does not model (#1340).
//!    The 0.173.0 recording adds six method names outside the CADRE contract (#1769).
//!    **CI obtains no `codex` at all.**
//!    The Codex npm package supplies the platform-specific binary, so this is a choice
//!    and not a limitation: pinning the
//!    generator in CI would download a binary on every run to reproduce, byte for byte, a file
//!    already in the repository. The checked-in snapshot is that reproduction, so CI compares
//!    against it directly and the gate needs no network, no npm, and no vendor CLI.
//!
//!    The cost was stated plainly and has since been paid down: the **pull-request** gate cannot
//!    notice the vendor moving, and only
//!    `tests/codex_contract.rs::the_installed_codex_still_matches_the_snapshot` can. That test is no
//!    longer developer-machine-only — `.github/workflows/vendor-drift.yml` installs
//!    `@openai/codex@latest` weekly and runs it, which was named here as the natural next step and
//!    withheld until it could be verified. It has been: the generator needs no credential and no
//!    network, `@openai/codex@latest` was `0.147.0` when the job was written, and the job asserts
//!    each check reported `1 passed` so that a renamed test is red rather than quietly absent.
//!    See issue #146.
//!
//! 2. **Schema normalisation.** Six rules, spelled out on `tests/codex_contract.rs::extract`:
//!    resolve `$ref` rather than compare it; treat `oneOf`/`anyOf` as alternatives and `allOf` as a
//!    conjunction, merging constraints written beside a combinator into every alternative; a path
//!    is present if any alternative carries it; drop prose (`description`, `title`, `format`,
//!    `default`); take `required` from an authored object's single alternative and report
//!    [`FindingCode::Unverifiable`] if it has more than one; emit through ordered maps so a refresh
//!    of an unchanged build produces no diff.
//!
//! # What this gate does **not** check, stated so a green run is not over-read
//!
//! - **Nested `required`.** Only the top-level `params`/`result` object's required properties are
//!   checked against what CADRE writes. A new required member of `clientInfo`, or of a `turn/start`
//!   `input` element, passes.
//! - **Array element shapes.** `turn/start`'s `input` is claimed as an array; the element type is
//!   not walked, so `{type,text,text_elements}` is unchecked.
//! - **Payloads forwarded whole.** `turn/completed` is handed to the client as an opaque `detail`,
//!   so nothing inside it is claimed, and a change within it reaches the client unread.
//! - **Anything below a recursive `$ref`.** The walk stops at a cycle. The consequence is a path
//!   reading as *absent* — a finding, not a silent pass — but a `required` property hidden behind
//!   one would be missed.
//! - **`additionalProperties`.** A property this generator accepts only through
//!   `additionalProperties` would read as absent. It emits `additionalProperties: false` on tagged
//!   variants and no `patternProperties` at all, so the case does not arise at the recorded build;
//!   if it starts to, the gate errs red and a human looks.
//!
//! 3. **How the modelled subset is extracted.** **Hand-maintained, in [`CONTRACT`], and fenced by
//!    tests rather than trusted.** Deriving it from the source was considered and rejected: the
//!    dependencies are `params.get("item")` and `.and_then(Value::as_str)` chains on untyped
//!    `serde_json::Value`, so a derivation would be a Rust parser guessing at dynamic field access —
//!    strictly weaker than a declaration, and wrong silently. The fences are
//!    `contract::tests::every_method_the_adapter_dispatches_on_is_in_the_contract` (against
//!    [`super::APPROVAL_METHODS`], the list the adapter really gates on) and
//!    `every_approval_method_is_a_server_request_that_writes_a_result`.
//!
//! 4. **Shared `definitions`.** Resolved into the claims that reach them, never compared as
//!    definitions. A change to a shared definition is CADRE's problem exactly where a modelled path
//!    depends on it, and invisible where none does. Comparing `definitions` wholesale would report
//!    a `NetworkPolicyAmendment` edit as a CADRE defect.
//!
//! 5. **Additive versus breaking.** See the section below; [`Finding::is_breaking`] is the whole
//!    rule in one function.
//!
//! 6. **Runtime policy on an unrecognised or unparsable version: continue, and say so.** Not
//!    "disable the driver". `cadre_adapter::version`'s header carries the argument — briefly: `0.133` to
//!    `0.147` moved two reply shapes without moving a major, so a version gate would have been
//!    equally wrong *and* would have refused to run. Numbers date the assumption; only this gate
//!    tests it.
//!
//! # The distinction the gate lives or dies on: additive versus breaking
//!
//! Codex shipped 70 server notifications and 95 client requests at the recorded build; CADRE models
//! 18 methods. If "the schema contains something we do not model" were a failure, this gate would be
//! red on the day it was written and ignored by the following week.
//!
//! So the rule is **one-directional**. A method or field in the schema that [`CONTRACT`] does not
//! claim is *additive*: reported as [`FindingCode::UnmodelledMethod`], counted, and never fatal. A
//! claim in [`CONTRACT`] that the schema no longer supports is *breaking* and fails the gate. See
//! [`Finding::is_breaking`], which is the whole distinction in one function so it cannot drift
//! between call sites.
//!
//! # Divergences that are known, and why they are listed rather than fixed here
//!
//! [`KNOWN_DIVERGENCES`] lists breaking findings that are true **today** and are somebody else's
//! work order — the §1 defects of
//! `docs/superpowers/specs/2026-08-17-acp-alignment-and-adapter-strategy-design.md`, which the same
//! Spec A fixes in a different change. Listing them is what makes the gate green on a repository
//! that has them, so a *new* divergence is visible.
//!
//! The fence against that becoming a dumping ground is symmetric: a listed divergence that no
//! longer occurs **also fails the gate**. A fix cannot land without deleting its entry, and an
//! entry cannot outlive the defect it excuses.

/// The `codex` build [`CONTRACT`]'s claims were evaluated against, and the version the checked-in
/// snapshot was generated by.
///
/// Bump this **and regenerate the snapshot** together; a stale string here is worse than none,
/// because it makes an old measurement look current. Same rule as
/// [`cadre_adapter::claude::wire::RECORDED_AGAINST`] — which, unlike this one, has nothing left to
/// re-measure it.
pub const RECORDED_AGAINST: &str = "codex-cli 0.173.0";

/// The exact command that produces the schema this crate is checked against.
///
/// Written down because the gate is only as reproducible as its input: `--out` takes a directory
/// and the generator writes ~39 files into it, including the four union files
/// (`ClientRequest.json`, `ClientNotification.json`, `ServerRequest.json`,
/// `ServerNotification.json`) that [`Role`] indexes.
pub const GENERATOR_COMMAND: &str = "codex app-server generate-json-schema --out <dir>";

/// How a claim in [`CONTRACT`] is known — [`cadre_adapter::claude::wire::Provenance`]'s two states, kept
/// deliberately identical so a reader of both modules meets one idea.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    /// Exercised against a real `codex app-server` — by `tests/live_*`, by a normalizer test over a
    /// captured payload, or by hand at a terminal — and recorded in the note.
    Recorded,
    /// Read out of the generated schema and believed, but never seen on this machine's wire.
    Inferred,
}

/// Which of the four generated union files a method belongs to, which is also its direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// We send it and wait for a result.
    ClientRequest,
    /// We send it and do not.
    ClientNotification,
    /// The server sends it and waits for a result from us.
    ServerRequest,
    /// The server sends it and does not.
    ServerNotification,
}

impl Role {
    /// The generated file that enumerates this role's methods.
    #[must_use]
    pub const fn union_file(self) -> &'static str {
        match self {
            Self::ClientRequest => "ClientRequest.json",
            Self::ClientNotification => "ClientNotification.json",
            Self::ServerRequest => "ServerRequest.json",
            Self::ServerNotification => "ServerNotification.json",
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClientRequest => "ClientRequest",
            Self::ClientNotification => "ClientNotification",
            Self::ServerRequest => "ServerRequest",
            Self::ServerNotification => "ServerNotification",
        }
    }

    /// Whether **CADRE** is the author of the object at `at`, and therefore owes it every required
    /// property.
    ///
    /// A one-liner rather than a field on [`MethodSpec`], because it is a consequence of the
    /// direction rather than an independent fact, and a field would let the two disagree.
    #[must_use]
    pub const fn authors(self, at: At) -> bool {
        matches!(
            (self, at),
            (Self::ClientRequest | Self::ClientNotification, At::Params)
                | (Self::ServerRequest, At::Result)
        )
    }
}

/// Which half of a method a claim is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// The `params` object.
    Params,
    /// The result object. For a [`Role::ClientRequest`] that is what we read back; for a
    /// [`Role::ServerRequest`] it is what we write.
    Result,
}

impl At {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Params => "params",
            Self::Result => "result",
        }
    }
}

/// How CADRE consumes the value at a path — the only type assertion the gate makes, and the one
/// that catches a field changing shape under us.
///
/// Hand-writing full JSON Schema types per claim would be a second schema to keep true. This is
/// instead a statement about *our own code*, checkable from either side: `serde_json::Value::as_str`
/// at a call site is [`Shape::Text`] here, and a vendor that turns the field into an object breaks
/// exactly that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Read or written with `as_str` / a string literal.
    Text,
    Integer,
    Boolean,
    Array,
    Object,
    /// Copied through without inspection. Presence is claimed; the type is not.
    Opaque,
}

impl Shape {
    /// The JSON Schema `type` this shape needs to be among those the schema allows. `None` for
    /// [`Shape::Opaque`], which asserts presence only.
    #[must_use]
    pub const fn json_type(self) -> Option<&'static str> {
        match self {
            Self::Text => Some("string"),
            Self::Integer => Some("integer"),
            Self::Boolean => Some("boolean"),
            Self::Array => Some("array"),
            Self::Object => Some("object"),
            Self::Opaque => None,
        }
    }
}

/// Whether CADRE produces the value at a path or consumes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    Reads,
    Writes,
}

/// One dependency of CADRE's on the vendor's schema.
#[derive(Debug, Clone, Copy)]
pub struct Claim {
    pub at: At,
    /// A dotted path *below* `at`. `""` names the object itself.
    pub path: &'static str,
    pub use_: Use,
    pub shape: Shape,
    /// String literals CADRE writes at this path. Each must be a value the schema accepts **as a
    /// bare string** — the distinction that the malformed legacy `denied` reply turns on, where
    /// `approved` is a bare string and `denied` is an object requiring `rejection`.
    pub literals: &'static [&'static str],
    /// Where in this crate the claim comes from. Not decoration: it is what a failing gate prints,
    /// and "some file reads `params.item.text`" is not an actionable failure.
    pub site: &'static str,
}

impl Claim {
    const fn reads(at: At, path: &'static str, shape: Shape, site: &'static str) -> Self {
        Self {
            at,
            path,
            use_: Use::Reads,
            shape,
            literals: &[],
            site,
        }
    }

    const fn writes(at: At, path: &'static str, shape: Shape, site: &'static str) -> Self {
        Self {
            at,
            path,
            use_: Use::Writes,
            shape,
            literals: &[],
            site,
        }
    }

    const fn writes_one_of(
        at: At,
        path: &'static str,
        literals: &'static [&'static str],
        site: &'static str,
    ) -> Self {
        Self {
            at,
            path,
            use_: Use::Writes,
            shape: Shape::Text,
            literals,
            site,
        }
    }
}

/// One method CADRE speaks, and everything it depends on about it.
#[derive(Debug, Clone, Copy)]
pub struct MethodSpec {
    pub method: &'static str,
    pub role: Role,
    pub provenance: Provenance,
    pub claims: &'static [Claim],
    /// Why it matters, or what surprised us about it.
    pub note: &'static str,
}

/// Every `codex app-server` method CADRE speaks, with every field dependency spelled out.
///
/// Ordered by the order a session meets them, as `wire.rs` orders its own — handshake, turn,
/// approvals, event stream — not alphabetically.
pub const CONTRACT: &[MethodSpec] = &[
    // ------------------------------------------------------------------ the handshake
    MethodSpec {
        method: "initialize",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::writes(At::Params, "clientInfo", Shape::Object, "adapter.rs::init"),
            Claim::writes(At::Params, "clientInfo.name", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "clientInfo.version", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "capabilities", Shape::Opaque, "adapter.rs::init"),
        ],
        note: "First frame of every session. The result is not read at all — CADRE waits for it \
               only to know the server is up — so no `At::Result` claim appears here, and that \
               absence is deliberate rather than an omission. The two `clientInfo` members are \
               claimed because they are written; note that `required` is only checked on the \
               *top-level* authored object, so a new required member of `clientInfo` itself would \
               not be caught (see the module header's stated limits).",
    },
    MethodSpec {
        method: "initialized",
        role: Role::ClientNotification,
        provenance: Provenance::Recorded,
        claims: &[],
        note: "The one client notification the protocol has. Sent, never read; the whole claim is \
               that the method still exists.",
    },
    MethodSpec {
        method: "skills/extraRoots/set",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[Claim::writes(
            At::Params,
            "extraRoots",
            Shape::Array,
            "adapter.rs::init",
        )],
        note: "Plugin skills (spec 2026-10-16 \"Plugin skills and prompts\"): the `skills/` of the \
               directory the daemon wrote, set once before `thread/start` on the session's own \
               app-server. Recorded on codex-cli 0.162.1 on 2026-10-16: the root appeared in \
               `skills/list` and the model used its skill unprompted. The answer is not read, and a \
               refusal is logged and survived -- an older Codex runs the chat without the skills.",
    },
    MethodSpec {
        method: "thread/start",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::writes(At::Params, "cwd", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "approvalPolicy", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "ephemeral", Shape::Boolean, "adapter.rs::init (provider probes only)"),
            Claim::writes(At::Params, "model", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "config", Shape::Object, "adapter.rs::init"),
            Claim::writes(At::Params, "sandbox", Shape::Text, "adapter.rs::init (no-approval mode only)"),
            Claim::writes(At::Params, "approvalsReviewer", Shape::Text, "adapter.rs::init (Approve for me, or leaving it)"),
            Claim::reads(At::Result, "approvalsReviewer", Shape::Text, "policy.rs::ThreadPolicy::record_reviewer"),
            Claim::reads(At::Result, "approvalPolicy", Shape::Opaque, "policy.rs::ThreadPolicy::record_thread"),
            Claim::reads(At::Result, "sandbox", Shape::Object, "policy.rs::ThreadPolicy::record_thread"),
            Claim::reads(At::Result, "thread.id", Shape::Text, "adapter.rs::init"),
        ],
        note: "`model` is omitted entirely when the binding names none, so the claim is about the \
               field existing, not about it being required. `config` likewise: it is the \
               per-thread override object `mcp::thread_config` builds from `SpawnArgs.mcpServers`, \
               in `config.toml`'s own vocabulary, and is omitted when the binding names no server. \
               What is *inside* it is `additionalProperties: true` at the recorded build, so the \
               gate can only claim the object; that `mcp_servers.<name>` starts a server was \
               measured live against 0.149.1, not read off the schema.",
    },
    MethodSpec {
        method: "thread/resume",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::writes(At::Params, "threadId", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "cwd", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "approvalPolicy", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "model", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "config", Shape::Object, "adapter.rs::init"),
            Claim::writes(At::Params, "sandbox", Shape::Text, "adapter.rs::init (no-approval mode only)"),
            Claim::writes(At::Params, "approvalsReviewer", Shape::Text, "adapter.rs::init (Approve for me, or leaving it)"),
            Claim::reads(At::Result, "approvalsReviewer", Shape::Text, "policy.rs::ThreadPolicy::record_reviewer"),
            Claim::reads(At::Result, "approvalPolicy", Shape::Opaque, "policy.rs::ThreadPolicy::record_thread"),
            Claim::reads(At::Result, "sandbox", Shape::Object, "policy.rs::ThreadPolicy::record_thread"),
            Claim::reads(At::Result, "thread.id", Shape::Text, "adapter.rs::init"),
        ],
        note: "Take-over and reconnect land here. A `thread.id` that stopped resolving would leave \
               `vendor_session_id()` empty and silently break resume. `config` rides a resume as \
               it rides a start, so a resumed thread gets the servers it was started with.",
    },
    MethodSpec {
        method: "thread/fork",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::writes(At::Params, "threadId", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "lastTurnId", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "cwd", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "approvalPolicy", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "model", Shape::Text, "adapter.rs::init"),
            Claim::writes(At::Params, "config", Shape::Object, "adapter.rs::init"),
            Claim::writes(At::Params, "sandbox", Shape::Text, "adapter.rs::init (no-approval mode only)"),
            Claim::writes(At::Params, "approvalsReviewer", Shape::Text, "adapter.rs::init (Approve for me, or leaving it)"),
            Claim::reads(At::Result, "approvalsReviewer", Shape::Text, "policy.rs::ThreadPolicy::record_reviewer"),
            Claim::reads(At::Result, "approvalPolicy", Shape::Opaque, "policy.rs::ThreadPolicy::record_thread"),
            Claim::reads(At::Result, "sandbox", Shape::Object, "policy.rs::ThreadPolicy::record_thread"),
            Claim::reads(At::Result, "thread.id", Shape::Text, "adapter.rs::init"),
        ],
        note: "\"Branch in new chat\" (#1027). `lastTurnId` is the cut: \"turns after `last_turn_id` \
               are omitted from the fork. The referenced turn cannot be in progress.\" The new \
               thread's id is `thread.id`, exactly as a start's; it must never fall back to the \
               source's, which is the one id this session is not.",
    },
    // ------------------------------------------------------------------ MCP
    MethodSpec {
        method: "mcpServer/startupStatus/updated",
        role: Role::ServerNotification,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::reads(At::Params, "name", Shape::Text, "mcp.rs::McpRoster::apply_startup"),
            Claim::reads(At::Params, "status", Shape::Text, "mcp.rs::McpRoster::apply_startup"),
            Claim::reads(At::Params, "error", Shape::Text, "mcp.rs::McpRoster::apply_startup"),
            Claim::reads(
                At::Params,
                "failureReason",
                Shape::Text,
                "mcp.rs::McpRoster::apply_startup",
            ),
        ],
        note: "One per server per transition (`starting`, `ready`, `failed`, `cancelled`), folded \
               into the `mcp_status` roster. `threadId` is carried but deliberately not claimed: \
               CADRE runs one thread per app-server process and the first of these arrive before \
               the `thread/start` answer, so it is never read. A `status` value this build has not \
               seen changes nothing rather than being guessed into one of CADRE's five.",
    },
    MethodSpec {
        method: "mcpServerStatus/list",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::writes(At::Params, "threadId", Shape::Text, "adapter.rs::on_mcp_startup"),
            Claim::writes(At::Params, "detail", Shape::Text, "adapter.rs::on_mcp_startup"),
            Claim::reads(At::Result, "data", Shape::Array, "mcp.rs::McpRoster::apply_list"),
        ],
        note: "Asked once per server that reaches `ready`, detached and bounded, for the tool count \
               the notification does not carry. `threadId` matters: without it the list answers \
               from the global config and the servers `thread/start` added for this session are \
               absent from it (measured). `detail: toolsAndAuthOnly` because the full inventory \
               carries every tool's input schema, none of which CADRE reads. The element shape \
               under `data` (`name`, `tools` as a map) is below this gate's granularity, as \
               `model/list`'s is; `apply_list` reads both defensively.",
    },
    MethodSpec {
        method: "turn/start",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::writes(At::Params, "threadId", Shape::Text, "adapter.rs::send"),
            Claim::writes(At::Params, "input", Shape::Array, "adapter.rs::send"),
            Claim::writes(At::Params, "approvalPolicy", Shape::Text, "adapter.rs::send (no-approval switch)"),
            Claim::writes(At::Params, "sandboxPolicy", Shape::Object, "adapter.rs::send (no-approval switch)"),
            Claim::writes(At::Params, "approvalsReviewer", Shape::Text, "adapter.rs::send (Approve for me switch)"),
            Claim::reads(At::Result, "turn.id", Shape::Text, "adapter.rs::send"),
            Claim::reads(At::Result, "turn.status", Shape::Text, "adapter.rs::send"),
        ],
        note: "Every user message. The `input` element shape (`{type:text,text,text_elements}`) is \
               below the granularity this gate checks; the claim is that `input` is still an array \
               on the params object.",
    },
    MethodSpec {
        method: "thread/compact/start",
        role: Role::ClientRequest,
        provenance: Provenance::Inferred,
        claims: &[Claim::writes(At::Params, "threadId", Shape::Text, "adapter.rs::compact")],
        note: "Explicit context compaction, verified against the pinned 0.164.0 generated schema. \
               Its empty result acknowledges dispatch; the correlated native turn completion \
               releases the operation reservation.",
    },
    MethodSpec {
        method: "account/rateLimits/read",
        role: Role::ClientRequest,
        provenance: Provenance::Inferred,
        claims: &[
            Claim::reads(At::Result, "rateLimits", Shape::Object, "provider_quota.rs::codex"),
            Claim::reads(At::Result, "rateLimitsByLimitId", Shape::Object, "provider_quota.rs::codex"),
            Claim::reads(At::Result, "rateLimits.primary.usedPercent", Shape::Integer, "provider_quota.rs::codex"),
            Claim::reads(At::Result, "rateLimits.primary.windowDurationMins", Shape::Integer, "provider_quota.rs::codex"),
            Claim::reads(At::Result, "rateLimits.primary.resetsAt", Shape::Integer, "provider_quota.rs::codex"),
            Claim::reads(At::Result, "rateLimits.secondary.usedPercent", Shape::Integer, "provider_quota.rs::codex"),
            Claim::reads(At::Result, "rateLimits.secondary.windowDurationMins", Shape::Integer, "provider_quota.rs::codex"),
            Claim::reads(At::Result, "rateLimits.secondary.resetsAt", Shape::Integer, "provider_quota.rs::codex"),
        ],
        note: "Provider quota snapshots, verified against the pinned 0.164.0 generated schema. \
               The dynamic multi-bucket map uses the same RateLimitSnapshot definition as the \
               legacy bucket; its keys cannot be addressed by this gate. Parser tests fence \
               those entries and treat missing or invalid values as unknown.",
    },
    MethodSpec {
        method: "thread/compacted",
        role: Role::ServerNotification,
        provenance: Provenance::Inferred,
        claims: &[Claim::reads(At::Params, "threadId", Shape::Text, "normalize.rs::notification_thread")],
        note: "Deprecated native occupancy invalidation, verified against the pinned 0.164.0 \
               generated schema. It does not release compaction reservations because it can \
               trail an earlier turn; turn/completed supplies the authoritative turn identity.",
    },
    MethodSpec {
        method: "config/read",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::writes(At::Params, "cwd", Shape::Text, "adapter.rs::configured_sandbox"),
            Claim::reads(At::Result, "config", Shape::Object, "policy.rs::sandbox_from_config"),
        ],
        note: "Leaving no-approval mode (#1417): the sandbox \"Ask me\" restores when the thread's own \
               answer could not say (a no-approval start, or a resume that came back full access). \
               Inside `config`, `sandbox_mode`, `sandbox_workspace_write` and `projects.<path>.\
               trust_level` are read in `config.toml`'s own vocabulary; the object is open at the \
               recorded build, so the gate can only claim it. Measured on codex-cli 0.163.0: the \
               mapping matched `thread/start`'s answer for an explicit mode, a trusted project and an \
               untrusted one. A failure falls back to read-only, never to full access.",
    },
    MethodSpec {
        method: "thread/archive",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[Claim::writes(At::Params, "threadId", Shape::Text, "adapter.rs::unload_subagents")],
        note: "Leaving no-approval mode (#1417) unloads each subagent, which keeps the sandbox it was \
               spawned with until then. Measured on codex-cli 0.163.0: a child spawned under full \
               access ran an out-of-workspace write unasked after the parent went back to \
               `on-request`, and asked once archived and reloaded.",
    },
    MethodSpec {
        method: "thread/unarchive",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[Claim::writes(At::Params, "threadId", Shape::Text, "adapter.rs::unload_subagents")],
        note: "Puts the subagent `thread/archive` unloaded back in the person's thread list. It stays \
               unloaded, so its next use still reloads it under the parent's policy (measured).",
    },
    MethodSpec {
        method: "model/list",
        role: Role::ClientRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::reads(At::Result, "data", Shape::Array, "adapter.rs::harvest_codex_models"),
            Claim::reads(
                At::Result,
                "nextCursor",
                Shape::Text,
                "adapter.rs::harvest_codex_models",
            ),
        ],
        note: "The model advertisement (design 2026-08-21 §5.2). Asked once per session, in a \
               detached task after the handshake, so it is on no critical path. \
               **No `At::Params` claim, and the absence is the statement**: every member of \
               `ModelListParams` is optional at the recorded build, so CADRE sends `{}` and \
               depends on nothing inside it — `includeHidden` is deliberately left at its default, \
               because the vendor's own word for those models is \"hidden from the default picker \
               list\" and this list is a picker. The element shape under `data` is below this \
               gate's granularity, exactly as `turn/start`'s `input` elements are; \
               `models.rs::codex_models_from_list` reads `id`, `displayName`, `description` and \
               `hidden` defensively for that reason, and a renamed member costs that entry rather \
               than the list. `nextCursor` is claimed because dropping it would silently truncate \
               a paginated answer to its first page.",
    },
    // ------------------------------------------------------------------ approvals we answer
    MethodSpec {
        method: "execCommandApproval",
        role: Role::ServerRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::writes_one_of(
                At::Result,
                "decision",
                &["approved", "approved_for_session"],
                "adapter.rs::approval_reply",
            ),
            // A denial is the one reply here that is **not** a bare string, and claiming the leaf
            // rather than the tag is what makes that checkable: `{\"denied\": \"…\"}` would satisfy
            // a claim on `decision.denied` and would still be refused by the vendor.
            Claim::writes(
                At::Result,
                "decision.denied.rejection",
                Shape::Text,
                "adapter.rs::approval_reply",
            ),
        ],
        note: "The legacy `ReviewDecision` dialect. `approved_for_session` is the vendor's own \
               persistent allow, so a session scope is honoured here rather than flattened to a \
               one-shot; the audit trail would otherwise record a standing rule the agent never \
               agreed to.",
    },
    MethodSpec {
        method: "applyPatchApproval",
        role: Role::ServerRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::writes_one_of(
                At::Result,
                "decision",
                &["approved", "approved_for_session"],
                "adapter.rs::approval_reply",
            ),
            Claim::writes(
                At::Result,
                "decision.denied.rejection",
                Shape::Text,
                "adapter.rs::approval_reply",
            ),
        ],
        note: "Same dialect, same `ReviewDecision` definition, claimed separately rather than \
               assumed to track its sibling.",
    },
    MethodSpec {
        method: "item/commandExecution/requestApproval",
        role: Role::ServerRequest,
        provenance: Provenance::Recorded,
        claims: &[Claim::writes_one_of(
            At::Result,
            "decision",
            &["accept", "acceptForSession", "decline"],
            "adapter.rs::approval_reply",
        )],
        note: "The v2 dialect, which rejects the legacy variants outright — which is why the \
               asking method is remembered beside the id rather than guessed.",
    },
    MethodSpec {
        method: "item/fileChange/requestApproval",
        role: Role::ServerRequest,
        provenance: Provenance::Recorded,
        claims: &[Claim::writes_one_of(
            At::Result,
            "decision",
            &["accept", "acceptForSession", "decline"],
            "adapter.rs::approval_reply",
        )],
        note: "Same three literals; a separate decision enum in the schema, so it is claimed \
               separately rather than assumed to track its sibling.",
    },
    MethodSpec {
        method: "item/permissions/requestApproval",
        role: Role::ServerRequest,
        provenance: Provenance::Recorded,
        claims: &[
            // Read, not merely forwarded: `requested_profile` requires an **object** here, and an
            // allow echoes it. A retype would make every escalation unanswerable.
            Claim::reads(
                At::Params,
                "permissions",
                Shape::Object,
                "adapter.rs::requested_profile",
            ),
            Claim::writes(
                At::Result,
                "permissions",
                Shape::Object,
                "adapter.rs::permissions_grant",
            ),
            Claim::writes_one_of(
                At::Result,
                "scope",
                &["turn", "session"],
                "adapter.rs::permissions_grant",
            ),
        ],
        note: "The one approval whose reply is a permission **grant** rather than a verdict: it \
               requires `permissions` and defines no `decision`, which is why it is dispatched by \
               name before the `item/` prefix is consulted. A deny has no representation in this \
               schema at all and is refused rather than invented, so no claim here corresponds to \
               one. `scope` reaches its enum through the `allOf: [{$ref}] + default` idiom, which \
               is why the walker has to treat `allOf` as a conjunction rather than a branch.",
    },
    MethodSpec {
        method: "mcpServer/elicitation/request",
        role: Role::ServerRequest,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::reads(At::Params, "serverName", Shape::Text, "adapter.rs::McpToolApproval::of"),
            Claim::reads(At::Params, "message", Shape::Text, "adapter.rs::McpToolApproval::of"),
            Claim::writes_one_of(
                At::Result,
                "action",
                &["accept", "decline"],
                "adapter.rs::McpToolApproval::reply",
            ),
        ],
        note: "Answered only when it is Codex asking to run an MCP tool whose `approval_mode` is \
               `prompt` (`_meta.codex_approval_kind: \"mcp_tool_call\"`), which the computer-use \
               server's non-read-only tools are. Recorded against codex-cli 0.163.0 by hand: the \
               tool's name is only in `message`, its arguments in `_meta.tool_params`, and an \
               `accept` with empty `content` runs it. Any other elicitation is a server's own form \
               question and is left unanswered.",
    },
    MethodSpec {
        method: "turn/steer",
        role: Role::ClientRequest,
        provenance: Provenance::Inferred,
        claims: &[
            Claim::writes(At::Params, "threadId", Shape::Text, "adapter.rs::steer"),
            Claim::writes(At::Params, "expectedTurnId", Shape::Text, "adapter.rs::steer"),
            Claim::writes(At::Params, "input", Shape::Array, "adapter.rs::steer"),
        ],
        note: "A message sent into the running turn (#1443). From the schema codex-cli 0.163.0 \
               generates (`TurnSteerParams`), and exercised live against that build: accepted \
               mid-turn, logged as a `userMessage` item, and the turn neither interrupted nor \
               restarted. With no active turn it answers JSON-RPC -32600 `no active turn to steer`, \
               which the adapter reads as NoTurn. The result (`turnId`) is not read.",
    },
    MethodSpec {
        method: "turn/interrupt",
        role: Role::ClientRequest,
        provenance: Provenance::Inferred,
        claims: &[
            Claim::writes(At::Params, "threadId", Shape::Text, "adapter.rs::interrupt"),
            Claim::writes(At::Params, "turnId", Shape::Text, "adapter.rs::interrupt"),
        ],
        note: "Interrupt the active turn, then await its terminal notification; verified against the 0.153.4 schema.",
    },
    // ------------------------------------------------------------------ the event stream
    MethodSpec {
        method: "thread/started",
        role: Role::ServerNotification,
        provenance: Provenance::Recorded,
        claims: &[],
        note: "Normalized to a bare `status` carrying the method name; no field is read.",
    },
    MethodSpec {
        method: "thread/closed",
        role: Role::ServerNotification,
        // From the schema the installed binary generates (`ThreadClosedNotification`), not from a
        // recording: no sub-agent has been run against the app-server on the recording machine.
        provenance: Provenance::Inferred,
        claims: &[Claim::reads(
            At::Params,
            "threadId",
            Shape::Text,
            "adapter.rs::start",
        )],
        note: "A sub-agent thread ending: routed to the child by `threadId`, it settles the child's \
               `subagent` snapshot and withdraws the child's open approvals (#1034).",
    },
    MethodSpec {
        method: "turn/started",
        role: Role::ServerNotification,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::reads(At::Params, "threadId", Shape::Text, "adapter.rs::start"),
            Claim::reads(At::Params, "turn.id", Shape::Text, "adapter.rs::start"),
        ],
        note: "Track the turn to interrupt without confusing another thread's notifications.",
    },
    MethodSpec {
        method: "turn/completed",
        role: Role::ServerNotification,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::reads(At::Params, "threadId", Shape::Text, "adapter.rs::start"),
            Claim::reads(At::Params, "turn.id", Shape::Text, "adapter.rs::start"),
            Claim::reads(At::Params, "turn.status", Shape::Text, "lifecycle.rs::classify_event"),
        ],
        note: "Confirms completion of the active turn; status distinguishes cancellation from success.",
    },
    MethodSpec {
        method: "item/agentMessage/delta",
        role: Role::ServerNotification,
        provenance: Provenance::Recorded,
        claims: &[],
        note: "Dropped on purpose — the whole message arrives once on `item/completed`. Claimed \
               anyway, because the *drop* depends on the method name still being this one; if it \
               were renamed, every token would fall through to the unknown-method branch and be \
               dropped too, so the bug would be invisible.",
    },
    MethodSpec {
        method: "turn/plan/updated",
        role: Role::ServerNotification,
        // `Inferred`: read out of the shipped binary's type table — `struct
        // TurnPlanUpdatedNotification with 4 elements`, `struct PlanItemArg with 2 elements`, and
        // the `plan`/`explanation`/`step`/`status` field names — but not yet seen on this machine's
        // wire, because reaching it needs a live Codex turn in which the model calls `update_plan`.
        // Promote to `Recorded` when a live test or a captured payload exercises it.
        provenance: Provenance::Inferred,
        claims: &[Claim::reads(
            At::Params,
            "plan",
            Shape::Array,
            "normalize.rs::turn_plan_updated",
        )],
        note: "The Codex checklist, which CADRE dropped entirely until now — the data was on the \
               wire and this match arm was missing, so a Codex session showed no plan while Claude \
               and every ACP agent showed one.\n\
               \n\
               **`plan.step` and `plan.status` are read and cannot be claimed here**, and that is a \
               limit of this gate rather than a gap in the reading. `resolve_path` walks \
               `properties` only and never steps into an array's `items`, so a path inside a list \
               element resolves to `present: false` — claiming them produced three \
               `SchemaMissing` findings against a schema that plainly has them. So the array is \
               claimed and its element shape is fenced by `normalize.rs`'s own tests instead, \
               including one asserting the `inProgress` rename specifically.\n\
               \n\
               That rename is the thing to know if this ever drifts: `TurnPlanStepStatus` is \
               `pending | inProgress | completed` and `PlanEntryStatus` is ACP's `in_progress`, so \
               the normalizer translates. A vendor rename would land in an open enum and draw as \
               nothing — a running step shown as not started, silently.\n\
               \n\
               `explanation` is deliberately unread: `PlanData` carries entries only, and widening \
               the vocabulary for a field one of three providers sends is the vendor bulge the \
               projection exists to avoid.",
    },
    MethodSpec {
        method: "thread/tokenUsage/updated",
        role: Role::ServerNotification,
        // `Inferred`: read off `codex app-server generate-json-schema` (0.162.1,
        // `ThreadTokenUsageUpdatedNotification`), not yet captured from this machine's wire.
        provenance: Provenance::Inferred,
        claims: &[
            Claim::reads(At::Params, "tokenUsage.last.totalTokens", Shape::Integer, "normalize.rs::token_usage"),
            Claim::reads(At::Params, "tokenUsage.modelContextWindow", Shape::Integer, "normalize.rs::token_usage"),
            Claim::reads(At::Params, "tokenUsage.total.totalTokens", Shape::Integer, "subagents.rs::observe"),
        ],
        note: "Context occupancy, as a `usage_update` the client's long-conversation hint reads \
               (#1383). `last` is the newest model call and therefore what is in context now; \
               `total` is the thread's cumulative spend, which the subagent roster shows and which \
               would overstate occupancy many times over. `modelContextWindow` is nullable, and a \
               reading without it is dropped rather than sent with a size of zero.",
    },
    MethodSpec {
        method: "item/plan/delta",
        role: Role::ServerNotification,
        provenance: Provenance::Inferred,
        claims: &[],
        note: "Dropped on purpose, and claimed for the reason `item/agentMessage/delta` is: the \
               drop depends on the name still being this one. The stakes are higher here, though. \
               A `plan` event is a replacement, so a delta rendered as one would not read as \
               'nothing changed' but as 'the plan is now just this' — i.e. as the agent having \
               abandoned every other step. Renaming it would send each fragment to the \
               unknown-method branch, which drops it too, so that failure would be silent.",
    },
    MethodSpec {
        method: "error",
        role: Role::ServerNotification,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::reads(At::Params, "error.message", Shape::Text, "normalize.rs::error_text"),
            Claim::reads(
                At::Params,
                "error.additionalDetails",
                Shape::Text,
                "normalize.rs::error_text",
            ),
            Claim::reads(At::Params, "willRetry", Shape::Boolean, "normalize.rs::error_text"),
        ],
        note: "How a Codex failure reaches the user, so a path that stops resolving here costs \
               them the error text itself. `error.message` is the `TurnError`'s one required \
               member and is the sentence shown; `additionalDetails` is nullable and appended when \
               set. `willRetry` is claimed because it changes what is *said* — a retrying failure \
               is marked as such — so losing it would silently turn every transient error into a \
               final one. `codexErrorInfo` is read by nothing and therefore claimed by nothing: it \
               is a machine classification, and showing it would be the JSON-blob defect again in \
               miniature.",
    },
    MethodSpec {
        method: "item/started",
        role: Role::ServerNotification,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::reads(At::Params, "item.type", Shape::Text, "normalize.rs::item_started"),
            Claim::reads(At::Params, "item.id", Shape::Opaque, "normalize.rs::item_started"),
            Claim::reads(At::Params, "item.command", Shape::Opaque, "normalize.rs::item_started"),
            Claim::reads(At::Params, "item.server", Shape::Text, "normalize.rs::item_started"),
            Claim::reads(At::Params, "item.tool", Shape::Text, "normalize.rs::item_started"),
            Claim::reads(At::Params, "item.arguments", Shape::Opaque, "normalize.rs::item_started"),
            Claim::reads(At::Params, "item.changes", Shape::Opaque, "normalize.rs::item_started"),
            Claim::reads(
                At::Params,
                "item.commandActions",
                Shape::Array,
                "normalize.rs::item_started",
            ),
            Claim::reads(At::Params, "item.cwd", Shape::Text, "normalize.rs::item_started"),
            Claim::reads(At::Params, "item.action", Shape::Opaque, "normalize.rs::item_started"),
            Claim::reads(At::Params, "item.query", Shape::Opaque, "normalize.rs::item_started"),
            Claim::reads(At::Params, "item.path", Shape::Opaque, "normalize.rs::item_started"),
        ],
        note: "Command, MCP, file-change, web-search and image-view calls share the tool event vocabulary; paths are selected by item.type. `commandActions` is the vendor's own classification of a command (read/search/listFiles) and is what lets a Codex read be drawn as a read.",
    },
    MethodSpec {
        method: "item/completed",
        role: Role::ServerNotification,
        provenance: Provenance::Recorded,
        claims: &[
            Claim::reads(At::Params, "item.type", Shape::Text, "normalize.rs::item_completed"),
            Claim::reads(At::Params, "item.text", Shape::Text, "normalize.rs::item_completed"),
            Claim::reads(At::Params, "item.id", Shape::Opaque, "normalize.rs::item_completed"),
            Claim::reads(
                At::Params,
                "item.aggregatedOutput",
                Shape::Text,
                "normalize.rs::item_completed",
            ),
            Claim::reads(At::Params, "item.exitCode", Shape::Integer, "normalize.rs::item_completed"),
            Claim::reads(At::Params, "item.durationMs", Shape::Integer, "normalize.rs::item_completed"),
            Claim::reads(At::Params, "item.summary", Shape::Array, "normalize.rs::item_completed"),
            Claim::reads(At::Params, "item.status", Shape::Text, "normalize.rs::item_completed"),
            Claim::reads(At::Params, "item.result", Shape::Opaque, "normalize.rs::item_completed"),
            Claim::reads(At::Params, "item.error", Shape::Opaque, "normalize.rs::item_completed"),
            Claim::reads(At::Params, "item.changes", Shape::Opaque, "normalize.rs::item_completed"),
        ],
        note: "The assistant's words, command results, MCP results and reasoning summaries reach a transcript here. `exitCode` is the one that decides `isError`, so a retype from integer \
               would mark every command successful. `durationMs` is forwarded for the tool row's footer; `summary` (never `content`) becomes a thinking status.",
    },
];

/// A machine-comparable code for a gate finding. Stable strings, because [`KNOWN_DIVERGENCES`]
/// names them and a renamed code would silently un-excuse a defect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FindingCode {
    /// The method is in no union file. Breaking.
    MethodAbsent,
    /// The method exists, but in a different union than [`CONTRACT`] claims — a direction change,
    /// which mis-routes every frame of it. Breaking.
    RoleMismatch,
    /// A claimed field path does not resolve. Breaking.
    PathAbsent,
    /// It resolves, but to a type CADRE does not consume. Breaking.
    TypeMismatch,
    /// A literal CADRE writes is not a value the schema accepts as a bare string. Breaking.
    ValueRejected,
    /// The schema requires a property of an object CADRE authors, and CADRE never writes it.
    /// Breaking.
    RequiredUnwritten,
    /// [`CONTRACT`] claims something the checked-in snapshot was not generated for. Breaking, and
    /// distinct from [`FindingCode::PathAbsent`] on purpose: it means "no evidence", not "the
    /// vendor disagrees", and the fix is to regenerate rather than to change the code.
    SnapshotStale,
    /// The schema turned an object CADRE **authors** into a union, and the gate has no single
    /// `required` set to check against — `{x}` or `{y}` intersects to nothing while a payload
    /// writing neither satisfies no branch. Breaking, because the alternative is to guess: a gate
    /// that cannot check something must say so rather than pass it.
    Unverifiable,
    /// The schema has a method [`CONTRACT`] does not claim. **Additive: never fatal.**
    UnmodelledMethod,
}

impl FindingCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MethodAbsent => "method-absent",
            Self::RoleMismatch => "role-mismatch",
            Self::PathAbsent => "path-absent",
            Self::TypeMismatch => "type-mismatch",
            Self::ValueRejected => "value-rejected",
            Self::RequiredUnwritten => "required-unwritten",
            Self::SnapshotStale => "snapshot-stale",
            Self::Unverifiable => "unverifiable",
            Self::UnmodelledMethod => "unmodelled-method",
        }
    }
}

/// One disagreement between [`CONTRACT`] and the schema.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub method: String,
    pub code: FindingCode,
    /// What the finding is *about* — a path, a literal, or `""` for a whole-method finding.
    /// Part of the identity, so `denied` being rejected and `approved` being rejected are two
    /// findings and excusing one does not excuse the other.
    pub subject: String,
    /// Prose for a human. **Not** part of the identity, so improving the wording does not
    /// invalidate a [`KNOWN_DIVERGENCES`] entry.
    pub detail: String,
}

impl Finding {
    #[must_use]
    pub fn new(
        method: impl Into<String>,
        code: FindingCode,
        subject: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            method: method.into(),
            code,
            subject: subject.into(),
            detail: detail.into(),
        }
    }

    /// **The distinction the gate lives on**, in one place so it cannot drift between call sites:
    /// everything except an unmodelled method fails the gate.
    #[must_use]
    pub const fn is_breaking(&self) -> bool {
        !matches!(self.code, FindingCode::UnmodelledMethod)
    }

    /// The identity a [`KNOWN_DIVERGENCES`] entry matches on.
    #[must_use]
    pub fn key(&self) -> String {
        format!("{}\t{}\t{}", self.method, self.code.as_str(), self.subject)
    }
}

/// A breaking finding that is true today, accepted, and owned by a named piece of work.
///
/// Not a suppression list. Two rules keep it from becoming one, and both are enforced by
/// `tests/codex_contract.rs`:
///
/// 1. An entry whose finding **no longer occurs** fails the gate. A fix must delete its entry.
/// 2. Nothing may be added here without `because` **citing** the work that removes it — a spec
///    section or a `docs/` path, not merely a sentence. A prose-length check was the first version
///    and was theatre: it passed anything long enough.
#[derive(Debug, Clone, Copy)]
pub struct KnownDivergence {
    pub method: &'static str,
    pub code: FindingCode,
    pub subject: &'static str,
    /// Who owns it and what closes it.
    pub because: &'static str,
}

impl KnownDivergence {
    #[must_use]
    pub fn key(&self) -> String {
        format!("{}\t{}\t{}", self.method, self.code.as_str(), self.subject)
    }
}

/// The divergences present at [`RECORDED_AGAINST`].
///
/// # The four that used to be here
///
/// The first version of this list carried the three §1 findings of
/// `docs/superpowers/specs/2026-08-17-acp-alignment-and-adapter-strategy-design.md` as four
/// entries — the malformed legacy `denied`, the dropped legacy `scope`, and the two halves of
/// `item/permissions/requestApproval` being unanswerable. #221 fixed all of them, and rule 1 then
/// did its job: the gate went **red for excusing findings that no longer occur** and stayed red
/// until these four entries were deleted. That is the interlock working, and it is the reason the
/// rule is symmetric — a suppression list that only ever grows is a list nobody trusts.
///
/// # The fifth, which this gate found itself
///
/// `error` read `params.message`, which `ErrorNotification` does not have, so every Codex error
/// reached the user as the stringified frame instead of its text. Nothing but this gate had noticed
/// — it is not a crash, and a JSON blob in a transcript looks like a payload rather than a bug —
/// which is the payment on the whole mechanism. #228 fixed it by reading the `TurnError` under
/// `error`, rule 1 went red for excusing a finding that no longer occurred, and the entry was
/// deleted in that same commit.
///
/// # The sixth, and why the list is now empty
///
/// `normalize.rs` handled `turn/failed`, a 0.133 notification the recorded build does not emit and
/// whose name `generate-json-schema` does not contain anywhere at 0.147. The branch read
/// `error.message`, which is a strict subset of what the `error` branch reads, so deleting it
/// costs no failure path: a turn failure arrives as `error`, and `error_text` shows the same
/// sentence plus `additionalDetails` and the retry marker. Removing the branch and its
/// `MethodSpec` made this entry excuse a finding that no longer occurs, rule 1 went red, and the
/// entry was deleted in that same commit.
///
/// # Empty is the intended resting state
///
/// Not a list that must have something in it. An entry is a breaking finding CADRE has *chosen*
/// to carry, so zero of them means the model and the recorded schema agree — and the two rules
/// still apply the moment one is added.
pub const KNOWN_DIVERGENCES: &[KnownDivergence] = &[];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn no_method_is_declared_twice() {
        // Two specs for one method would let a claim be checked against one of them and a
        // divergence excused against the other.
        let mut seen = BTreeSet::new();
        for spec in CONTRACT {
            assert!(
                seen.insert(spec.method),
                "{} is declared twice",
                spec.method
            );
        }
    }

    #[test]
    fn every_method_the_adapter_dispatches_on_is_in_the_contract() {
        // The fence against the contract and the code parting company: `APPROVAL_METHODS` is what
        // `is_approval_method` actually gates on, so a method added there and not here would be
        // answered by an adapter no gate is checking.
        let declared: BTreeSet<&str> = CONTRACT.iter().map(|s| s.method).collect();
        for method in super::super::APPROVAL_METHODS {
            assert!(
                declared.contains(method),
                "{method} is answered but not declared in CONTRACT"
            );
        }
    }

    #[test]
    fn every_approval_method_is_a_server_request_that_writes_a_result() {
        // The shape the two reply dialects depend on. A claim recorded at `At::Params` here would
        // check the question rather than our answer, and the answer is the half that has been wrong.
        for spec in CONTRACT
            .iter()
            .filter(|s| super::super::is_approval_method(s.method))
        {
            assert_eq!(spec.role, Role::ServerRequest, "{}", spec.method);
            assert!(
                spec.claims
                    .iter()
                    .any(|c| c.at == At::Result && c.use_ == Use::Writes),
                "{} declares no written result",
                spec.method
            );
        }
    }

    #[test]
    fn a_known_divergence_cites_the_work_that_removes_it() {
        // Rule 2 of the two that keep the list from becoming a suppression list. A length check was
        // the first version of this and was theatre — it passed any sentence long enough — so the
        // requirement is a *citation*: a spec section or a repository path a reader can open.
        // Rule 1 — that a stale entry fails — needs the schema and lives in
        // `tests/codex_contract.rs`.
        for divergence in KNOWN_DIVERGENCES {
            assert!(
                divergence.because.contains("Spec A")
                    || divergence.because.contains("docs/superpowers/specs/"),
                "{} cites no work order: {}",
                divergence.key(),
                divergence.because
            );
            assert!(
                CONTRACT.iter().any(|s| s.method == divergence.method),
                "{} excuses a method no longer in CONTRACT",
                divergence.key()
            );
        }
    }

    #[test]
    fn no_divergence_is_listed_twice() {
        let mut seen = BTreeSet::new();
        for divergence in KNOWN_DIVERGENCES {
            assert!(
                seen.insert(divergence.key()),
                "{} is listed twice",
                divergence.key()
            );
        }
    }

    #[test]
    fn only_an_unmodelled_method_is_additive() {
        // The one-directional rule, asserted rather than trusted to a `match` nobody re-reads: a
        // new code defaulting to non-breaking is how a gate turns into a no-op.
        let additive = Finding::new("x", FindingCode::UnmodelledMethod, "", "");
        assert!(!additive.is_breaking());
        for code in [
            FindingCode::MethodAbsent,
            FindingCode::RoleMismatch,
            FindingCode::PathAbsent,
            FindingCode::TypeMismatch,
            FindingCode::ValueRejected,
            FindingCode::RequiredUnwritten,
            FindingCode::SnapshotStale,
            FindingCode::Unverifiable,
        ] {
            assert!(Finding::new("x", code, "", "").is_breaking(), "{code:?}");
        }
    }

    #[test]
    fn a_findings_identity_excludes_its_prose() {
        // So that improving a message does not silently un-excuse a known divergence.
        let a = Finding::new("m", FindingCode::PathAbsent, "params.x", "one wording");
        let b = Finding::new("m", FindingCode::PathAbsent, "params.x", "another wording");
        assert_eq!(a.key(), b.key());
    }

    #[test]
    fn the_recorded_version_is_a_readable_one() {
        // `VersionReport` compares against this string; an unparsable recording would make every
        // machine report `Drift::Unknown` and the probe would quietly answer nothing.
        assert_eq!(
            cadre_adapter::version::Version::find_in(RECORDED_AGAINST),
            Some(cadre_adapter::version::Version::new(0, 173, 0))
        );
    }
}
