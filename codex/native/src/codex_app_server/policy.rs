//! CADRE's no-approval mode, carried out by Codex itself (#1417).
//!
//! # What Codex offers, measured against `codex-cli 0.163.0`
//!
//! - `thread/start`, `thread/resume` and `thread/fork` take `approvalPolicy` and a `sandbox` mode
//!   (`read-only` | `workspace-write` | `danger-full-access`), and answer with the policy and the
//!   sandbox the thread actually got.
//! - `turn/start` takes `approvalPolicy` and a `sandboxPolicy` object, documented as "for this turn
//!   and subsequent turns". Nothing else changes them: `turn/steer` carries input only, and no other
//!   client method touches the policy. **A turn already running keeps what it started with.**
//! - The override is **persisted**. A thread turned with `dangerFullAccess` and later resumed with
//!   no `sandbox` comes back as `dangerFullAccess` — so "send nothing and let Codex's default apply"
//!   does not restore anything, and leaving no-approval mode always sends an explicit sandbox.
//! - A subagent takes its parent's policy **when it is spawned** and keeps it. A later parent turn
//!   under `on-request` does not reach a child already loaded, `thread/resume` on the child does not
//!   either, and a `turn/start` addressed to the child is refused ("direct app-server input is not
//!   allowed for multi-agent v2 sub-agents"). A child that is unloaded (`thread/archive`, then
//!   `thread/unarchive` to put it back) is reloaded on its next use under the parent's policy.
//!
//! - `sandbox: "workspace-write"` on `thread/start` / `resume` / `fork` wins over a configured
//!   `sandbox_mode = "danger-full-access"`, and over a full-access override persisted into a thread
//!   that was not loaded yet. It keeps the person's `[sandbox_workspace_write]` table (network
//!   access, extra writable roots). Under it with `on-request`, a write outside the workspace, a
//!   network command and a write to `.git` each raise an approval request rather than failing
//!   silently: the model asks to rerun the command outside the sandbox.
//!
//! # The one rule
//!
//! **Codex never runs "Ask me" with full access** (#1436): not from the person's own
//! `danger-full-access`, and not after a person asked for approvals again (#1417). "Ask me" sends
//! `workspace-write` whenever a thread starts, [`ThreadPolicy::next`] sends it back on the next turn
//! after full access, the session refuses the switch while a turn it cannot change is running, and
//! unloads the subagents that could still hold the old sandbox. Full access is "Full access".

use serde_json::{json, Value};

/// The `approvalPolicy` CADRE's "Ask me" sends: Codex asks before anything its sandbox stops.
pub const ASK: &str = "on-request";
/// The `sandbox` mode CADRE's "Ask me" (and "Approve for me") sends on `thread/start` / `resume` /
/// `fork` (#1436): a sandbox for `on-request` to ask about. Never the person's own `sandbox_mode`,
/// which may be `danger-full-access`, under which Codex asks nothing.
pub const ASK_SANDBOX_MODE: &str = "workspace-write";
/// The `approvalPolicy` of no-approval mode: Codex asks nobody.
pub const NEVER: &str = "never";

/// `approvalsReviewer` for CADRE's "Approve for me": Codex's own reviewer decides each approval
/// first, and only what it will not approve reaches a person.
pub const AUTO_REVIEW: &str = "auto_review";
/// `approvalsReviewer` for every other mode: approvals go to the user, which is CADRE's gate.
pub const USER_REVIEW: &str = "user";

/// `turn/start`'s spelling of the `danger-full-access` sandbox.
#[must_use]
pub fn full_access() -> Value {
    json!({ "type": "dangerFullAccess" })
}

/// `read-only`, the strictest sandbox — what "Ask me" falls back to when its `workspace-write`
/// settings cannot be read. Stricter than `workspace-write` asks more often; it never asks less.
#[must_use]
pub fn read_only() -> Value {
    json!({ "type": "readOnly", "networkAccess": false })
}

/// What one `turn/start` has to carry, as [`ThreadPolicy::next`] decides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// The thread already runs the policy the mode asks for: send no override, so the request is
    /// byte-identical to the one that shipped before #1417.
    Nothing,
    /// Send `approvalPolicy` and `sandboxPolicy`; on success, Codex runs these from now on.
    Send { approval: Value, sandbox: Value },
    /// The thread may hold a full-access sandbox and "Ask me" is due, but the sandbox to restore is
    /// not known yet. Read it ([`ask_sandbox_from_config`]), [`ThreadPolicy::know_ask_sandbox`], ask again.
    NeedAskSandbox,
}

/// The approval policy of one Codex thread: what CADRE wants and what Codex was last given.
#[derive(Debug, Default)]
pub struct ThreadPolicy {
    /// CADRE's no-approval mode is on.
    bypass: bool,
    /// `(approvalPolicy, sandbox)` the thread was last started, resumed or turned under, as Codex
    /// reported it or as CADRE last sent it.
    applied: (Value, Value),
    /// The sandbox "Ask me" restores — the one the person's own Codex configuration gives. `None`
    /// until something said: an "Ask me" start's answer, or [`ask_sandbox_from_config`]. Never full
    /// access.
    ask_sandbox: Option<Value>,
    /// CADRE's "Approve for me" is on: approvals go to Codex's reviewer.
    auto_review: bool,
    /// The `approvalsReviewer` the thread was last started, resumed or turned under. `None` when it
    /// may be the reviewer: an override in flight, or an answer that did not say.
    applied_reviewer: Option<String>,
}

/// One `approvalsReviewer` as the policy compares it: Codex's legacy name for the reviewer is the
/// reviewer.
fn reviewer_of(value: &str) -> &str {
    if value == "guardian_subagent" {
        AUTO_REVIEW
    } else {
        value
    }
}

impl ThreadPolicy {
    /// Record what `thread/start` / `resume` / `fork` answered.
    ///
    /// `sent_approval` stands in for an answer that does not say, and a requested bypass stands in
    /// for a sandbox the answer does not report. That over-assumes full access, which is the safe
    /// direction: the cost is one redundant override on the way out, where under-assuming it would
    /// send nothing and leave Codex unsandboxed under "Ask me". (#1428 took the same line for a
    /// Claude host that does not report its launch mode.)
    ///
    /// `fresh` is a `thread/start`. A resume or a fork carries history, which may include a
    /// no-approval run Codex persisted, so one whose answer names no usable sandbox is taken as full
    /// access too. A fresh "Ask me" thread cannot have been given one, and an answer that says
    /// nothing about it is left alone, as before #1417. (Raised by an independent review.)
    pub fn record_thread(
        &mut self,
        answer: &Value,
        bypass: bool,
        sent_approval: &str,
        fresh: bool,
    ) {
        let approval = answer
            .get("approvalPolicy")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| json!(sent_approval));
        let sandbox = answer
            .get("sandbox")
            .filter(|v| is_sandbox(v))
            .cloned()
            .unwrap_or_else(|| {
                if bypass || !fresh {
                    full_access()
                } else {
                    Value::Null
                }
            });
        self.bypass = bypass;
        /*
          **An "Ask me" thread's own sandbox is the one to come back to** — the `workspace-write`
          it was started, resumed or forked with. Never a full-access one: on a resume that may be a
          no-approval run persisted into the thread, and on any thread a Codex that did not honour
          the `sandbox` sent; taking it as "what Ask me gave" is how "Ask me" would run without
          asking (#1436). A full-access answer leaves the question to `ask_sandbox_from_config`.
        */
        if !bypass && !is_full_access(&sandbox) && is_sandbox(&sandbox) {
            self.ask_sandbox = Some(sandbox.clone());
        }
        self.applied = (approval, sandbox);
    }

    /// Record the reviewer `thread/start` / `resume` / `fork` answered with, or `sent` when the
    /// answer does not say. Nothing sent and nothing said leaves it unknown, which [`Self::reviewer_next`]
    /// treats as possibly the reviewer: a redundant `user` costs nothing, a missing one leaves
    /// approvals with a model after a person asked for them back.
    pub fn record_reviewer(&mut self, answer: &Value, auto_review: bool, sent: Option<&str>) {
        self.auto_review = auto_review;
        self.applied_reviewer = answer
            .get("approvalsReviewer")
            .and_then(Value::as_str)
            .or(sent)
            .map(|value| reviewer_of(value).to_owned());
    }

    /// Switch "Approve for me" on or off. It reaches Codex on the next `turn/start`.
    pub fn set_auto_review(&mut self, auto_review: bool) {
        self.auto_review = auto_review;
    }

    #[must_use]
    pub fn auto_review(&self) -> bool {
        self.auto_review
    }

    /// The `approvalsReviewer` the next `turn/start` carries, if it must change.
    #[must_use]
    pub fn reviewer_next(&self) -> Option<&'static str> {
        let desired = if self.auto_review {
            AUTO_REVIEW
        } else {
            USER_REVIEW
        };
        (self.applied_reviewer.as_deref() != Some(desired)).then_some(desired)
    }

    /// A `turn/start` carrying a reviewer override is about to be written; until it is accepted the
    /// thread may hold either, so whichever comes next is sent again. See [`Self::dispatching`].
    pub fn reviewer_dispatching(&mut self) {
        self.applied_reviewer = None;
    }

    /// A `turn/start` carrying `reviewer` was accepted.
    pub fn reviewer_applied(&mut self, reviewer: &str) {
        self.applied_reviewer = Some(reviewer_of(reviewer).to_owned());
    }

    /// Switch no-approval mode on or off. It reaches Codex on the next `turn/start` ([`Self::next`]).
    pub fn set_bypass(&mut self, bypass: bool) {
        self.bypass = bypass;
    }

    #[must_use]
    pub fn bypass(&self) -> bool {
        self.bypass
    }

    /// The "Ask me" sandbox, read when [`Next::NeedAskSandbox`] asked for it. Full access is not an
    /// "Ask me" sandbox (#1436) and is taken as `read-only`.
    pub fn know_ask_sandbox(&mut self, sandbox: Value) {
        self.ask_sandbox = Some(if is_full_access(&sandbox) {
            read_only()
        } else {
            sandbox
        });
    }

    /// What the next `turn/start` carries.
    ///
    /// - No-approval mode: `never` + full access, unless the thread already runs exactly that.
    /// - "Ask me" on a thread that cannot be holding full access or `never`: nothing. It runs the
    ///   `workspace-write` it was started with.
    /// - "Ask me" on a thread that may be: `on-request` with the "Ask me" sandbox — never full
    ///   access, whatever the person's own `sandbox_mode` says (#1436).
    #[must_use]
    pub fn next(&self) -> Next {
        let desired = if self.bypass {
            (json!(NEVER), full_access())
        } else {
            if !self.may_skip_asking() {
                return Next::Nothing;
            }
            let Some(sandbox) = &self.ask_sandbox else {
                return Next::NeedAskSandbox;
            };
            (json!(ASK), sandbox.clone())
        };
        if desired == self.applied {
            Next::Nothing
        } else {
            Next::Send {
                approval: desired.0,
                sandbox: desired.1,
            }
        }
    }

    /// A `turn/start` carrying `next`'s override was accepted, so Codex runs it from now on.
    pub fn applied(&mut self, approval: Value, sandbox: Value) {
        self.applied = (approval, sandbox);
    }

    /// A `turn/start` carrying an override is about to be written, and its outcome may never be
    /// read: the request can fail, or the `send` be dropped, after Codex took it. Until
    /// [`Self::applied`] says otherwise the thread is taken as possibly unsandboxed, so whichever
    /// mode comes next sends its override again — a redundant override costs nothing, a missing
    /// one leaves full access. (Raised by an independent review.)
    pub fn dispatching(&mut self) {
        self.applied = (Value::Null, full_access());
    }

    /// The thread may currently skip asking: `never`, or a full-access sandbox.
    fn may_skip_asking(&self) -> bool {
        self.applied.0 != json!(ASK) || is_full_access(&self.applied.1)
    }
}

/// A sandbox policy this can reason about: an object naming its `type`.
fn is_sandbox(sandbox: &Value) -> bool {
    sandbox.get("type").and_then(Value::as_str).is_some()
}

fn is_full_access(sandbox: &Value) -> bool {
    sandbox.get("type").and_then(Value::as_str) == Some("dangerFullAccess")
}

/// The sandbox "Ask me" runs under, from `config/read`'s `config`: always `workspace-write` (#1436),
/// shaped by the person's own `[sandbox_workspace_write]` table exactly as Codex shapes it when
/// `thread/start` names that mode.
///
/// `sandbox_mode` and project trust are **not** consulted. "Ask me" sends `workspace-write` on every
/// `thread/start`, `resume` and `fork`, so a configured `danger-full-access` — under which Codex
/// never has anything to ask about — cannot reach it; full access is what "Full access" is for. A
/// table that is missing or unreadable gives Codex's defaults: no network, no extra writable roots.
#[must_use]
pub fn ask_sandbox_from_config(config: &Value) -> Value {
    let w = config
        .get("sandbox_workspace_write")
        .unwrap_or(&Value::Null);
    json!({
        "type": "workspaceWrite",
        "writableRoots": w.get("writable_roots").filter(|v| v.is_array()).cloned().unwrap_or_else(|| json!([])),
        "networkAccess": w.get("network_access").and_then(Value::as_bool).unwrap_or(false),
        "excludeTmpdirEnvVar": w.get("exclude_tmpdir_env_var").and_then(Value::as_bool).unwrap_or(false),
        "excludeSlashTmp": w.get("exclude_slash_tmp").and_then(Value::as_bool).unwrap_or(false),
    })
}

#[cfg(test)]
mod reviewer_tests {
    use super::*;

    #[test]
    fn approve_for_me_is_sent_once_and_leaving_it_sends_the_user_back() {
        let mut policy = ThreadPolicy::default();
        policy.record_reviewer(&json!({ "approvalsReviewer": "user" }), false, None);
        assert_eq!(
            policy.reviewer_next(),
            None,
            "an asking thread sends nothing"
        );
        policy.set_auto_review(true);
        assert_eq!(policy.reviewer_next(), Some(AUTO_REVIEW));
        policy.reviewer_dispatching();
        policy.reviewer_applied(AUTO_REVIEW);
        assert_eq!(policy.reviewer_next(), None);
        policy.set_auto_review(false);
        assert_eq!(policy.reviewer_next(), Some(USER_REVIEW));
    }

    #[test]
    fn an_unknown_or_unaccepted_reviewer_is_taken_as_possibly_the_model() {
        let mut policy = ThreadPolicy::default();
        policy.record_reviewer(&json!({}), false, None);
        assert_eq!(policy.reviewer_next(), Some(USER_REVIEW));
        policy.record_reviewer(
            &json!({ "approvalsReviewer": "guardian_subagent" }),
            false,
            None,
        );
        assert_eq!(
            policy.reviewer_next(),
            Some(USER_REVIEW),
            "the legacy name is the reviewer"
        );
        policy.reviewer_applied(USER_REVIEW);
        policy.reviewer_dispatching();
        assert_eq!(
            policy.reviewer_next(),
            Some(USER_REVIEW),
            "an override in flight may not have landed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask_start(sandbox: Value) -> ThreadPolicy {
        let mut policy = ThreadPolicy::default();
        policy.record_thread(
            &json!({ "approvalPolicy": "on-request", "sandbox": sandbox }),
            false,
            ASK,
            true,
        );
        policy
    }

    fn workspace() -> Value {
        json!({ "type": "workspaceWrite", "writableRoots": [], "networkAccess": false,
                "excludeTmpdirEnvVar": false, "excludeSlashTmp": false })
    }

    #[test]
    fn an_ask_thread_that_never_bypassed_sends_nothing() {
        assert_eq!(ask_start(workspace()).next(), Next::Nothing);
    }

    /// **"Ask me" never keeps full access, even the person's own** (#1436). An "Ask me" thread that
    /// reports `dangerFullAccess` — a Codex that did not honour the `workspace-write` it was sent,
    /// or one still loaded with a persisted override — is sandboxed on its next turn, and the
    /// sandbox it gets back is never full access, whatever the configuration says.
    #[test]
    fn an_ask_thread_reporting_full_access_is_sandboxed_on_its_next_turn() {
        let mut policy = ask_start(full_access());
        assert_eq!(policy.next(), Next::NeedAskSandbox);
        policy.know_ask_sandbox(ask_sandbox_from_config(
            &json!({ "sandbox_mode": "danger-full-access" }),
        ));
        assert_eq!(
            policy.next(),
            Next::Send {
                approval: json!(ASK),
                sandbox: workspace()
            }
        );

        let mut handed_full_access = ask_start(full_access());
        handed_full_access.know_ask_sandbox(full_access());
        assert_eq!(
            handed_full_access.next(),
            Next::Send {
                approval: json!(ASK),
                sandbox: read_only()
            },
            "full access is not an Ask me sandbox"
        );
    }

    #[test]
    fn a_bypass_start_needs_nothing_until_approvals_come_back() {
        let mut policy = ThreadPolicy::default();
        policy.record_thread(
            &json!({ "approvalPolicy": "never", "sandbox": full_access() }),
            true,
            NEVER,
            true,
        );
        assert_eq!(policy.next(), Next::Nothing);
        policy.set_bypass(false);
        assert_eq!(policy.next(), Next::NeedAskSandbox);
        policy.know_ask_sandbox(workspace());
        assert_eq!(
            policy.next(),
            Next::Send {
                approval: json!(ASK),
                sandbox: workspace()
            }
        );
    }

    /// The way in and back out on one thread: the configured sandbox comes back, not full access.
    #[test]
    fn leaving_no_approval_mode_restores_the_sandbox_the_chat_had() {
        let mut policy = ask_start(workspace());
        policy.set_bypass(true);
        let Next::Send { approval, sandbox } = policy.next() else {
            panic!("entering no-approval mode sends the bypass");
        };
        assert_eq!((&approval, &sandbox), (&json!(NEVER), &full_access()));
        policy.applied(approval, sandbox);
        assert_eq!(policy.next(), Next::Nothing, "and only once");

        policy.set_bypass(false);
        assert_eq!(
            policy.next(),
            Next::Send {
                approval: json!(ASK),
                sandbox: workspace()
            }
        );
    }

    /// A switch in and straight back out before any turn ran sends nothing: Codex never had it.
    #[test]
    fn a_bypass_no_turn_ever_carried_leaves_nothing_to_undo() {
        let mut policy = ask_start(workspace());
        policy.set_bypass(true);
        policy.set_bypass(false);
        assert_eq!(policy.next(), Next::Nothing);
    }

    /// **A resumed thread's full access is not taken as "what Ask me gave".** Codex persists a turn
    /// override, so a chat last run without approvals resumes as `dangerFullAccess` even though the
    /// resume asked for `on-request`. Taking that at its word would leave "Ask me" unsandboxed.
    #[test]
    fn a_resume_that_reports_full_access_is_corrected_on_the_first_turn() {
        let mut policy = ThreadPolicy::default();
        policy.record_thread(
            &json!({ "approvalPolicy": "on-request", "sandbox": full_access() }),
            false,
            ASK,
            false,
        );
        assert_eq!(policy.next(), Next::NeedAskSandbox);
        policy.know_ask_sandbox(workspace());
        assert!(matches!(policy.next(), Next::Send { .. }));
    }

    /// **A resume or fork that does not say which sandbox it has is taken as full access**, and so
    /// is a sandbox with no `type`: its history may hold a persisted no-approval run, and taking
    /// silence as "asking" would leave it there. A fresh start has no such history.
    #[test]
    fn a_resume_that_does_not_name_its_sandbox_is_taken_as_full_access() {
        for sandbox in [None, Some(json!({})), Some(json!(null))] {
            let mut answer = json!({ "approvalPolicy": "on-request" });
            if let Some(sandbox) = sandbox.clone() {
                answer["sandbox"] = sandbox;
            }
            let mut resumed = ThreadPolicy::default();
            resumed.record_thread(&answer, false, ASK, false);
            assert_eq!(resumed.next(), Next::NeedAskSandbox, "{sandbox:?}");

            let mut fresh = ThreadPolicy::default();
            fresh.record_thread(&answer, false, ASK, true);
            assert_eq!(fresh.next(), Next::Nothing, "{sandbox:?}");
        }
    }

    /// **An override whose outcome was never read is assumed to have landed**, in the direction
    /// that resends: after a lost "into no-approval" turn, the way out is still sent.
    #[test]
    fn an_override_whose_answer_was_lost_is_sent_again() {
        let mut policy = ask_start(workspace());
        policy.set_bypass(true);
        assert!(matches!(policy.next(), Next::Send { .. }));
        policy.dispatching();
        // The answer never came. Back to asking:
        policy.set_bypass(false);
        assert_eq!(
            policy.next(),
            Next::Send {
                approval: json!(ASK),
                sandbox: workspace()
            }
        );
    }

    /// An answer that does not report its policy is taken at what was asked for — and a requested
    /// bypass at full access, so the way out is still sent.
    #[test]
    fn an_answer_that_does_not_say_is_taken_at_the_request() {
        let mut policy = ThreadPolicy::default();
        policy.record_thread(&json!({ "thread": { "id": "t" } }), true, NEVER, true);
        assert_eq!(policy.next(), Next::Nothing);
        policy.set_bypass(false);
        assert_eq!(policy.next(), Next::NeedAskSandbox);

        let mut asking = ThreadPolicy::default();
        asking.record_thread(&json!({ "thread": { "id": "t" } }), false, ASK, true);
        assert_eq!(
            asking.next(),
            Next::Nothing,
            "an older or silent server is left alone"
        );
    }

    /// The "Ask me" sandbox is `workspace-write` whatever `sandbox_mode` and trust say (#1436),
    /// shaped by the person's `[sandbox_workspace_write]` table as Codex shapes it.
    #[test]
    fn the_ask_sandbox_is_workspace_write_whatever_the_configuration_says() {
        for config in [
            json!({ "sandbox_mode": "danger-full-access" }),
            json!({ "sandbox_mode": "read-only" }),
            json!({ "sandbox_mode": "a-future-mode" }),
            json!({ "projects": { "/repo": { "trust_level": "untrusted" } } }),
            json!({}),
            Value::Null,
        ] {
            assert_eq!(ask_sandbox_from_config(&config), workspace(), "{config}");
        }
        assert_eq!(
            ask_sandbox_from_config(&json!({
                "sandbox_mode": "danger-full-access",
                "sandbox_workspace_write": { "network_access": true, "writable_roots": ["/x"],
                                             "exclude_slash_tmp": true },
            })),
            json!({ "type": "workspaceWrite", "writableRoots": ["/x"], "networkAccess": true,
                    "excludeTmpdirEnvVar": false, "excludeSlashTmp": true })
        );
    }
}
