//! CADRE's `allow`/`deny` × `once`/`session` resolved against ACP's offered *options*.
//!
//! Follows `docs/superpowers/specs/2026-08-17-permission-translation-matrix.md` §4.3–§4.4, which
//! already worked this out. The three findings that shape every function here:
//!
//! 1. **A response selects an `optionId`. It never sends a `kind`.** `kind` appears only in the
//!    request's `options[]`, and the schema calls it a *hint*. Code that reasons in terms of
//!    "send `allow_always`" has already mis-modelled the protocol.
//! 2. **The option set is the agent's to define.** An agent may offer one option, or four, or
//!    names nobody has seen. A client cannot choose something that was not offered — so a
//!    decision CADRE can express is not necessarily a decision this request can carry.
//! 3. **`cancelled` is an outcome, not a denial.** It reports that a pending question died with a
//!    turn CADRE itself cancelled. It is never the answer to "the user said no".
//!
//! # The resolution policy, stated because the matrix demands one
//!
//! §4.3 warns that "a translator that picks *the first option whose kind is X* is guessing; that
//! guess must be written down as a documented policy with a defined fallback". So:
//!
//! - **First match in the agent's own order.** Several options may share a `kind` (nothing forbids
//!   two `allow_once` options with different names), and the agent listed them in some order. That
//!   order is the only signal there is, and taking the first is the only choice that does not
//!   invent a preference — CADRE has no basis to prefer the agent's third `allow_once` over its
//!   first.
//! - **No cross-kind fallback for `allow`.** If a `session`-scoped allow is asked for and no
//!   `allow_always` was offered, CADRE **refuses** rather than sending `allow_once`. Downgrading
//!   would record a standing permission in the audit trail that was never applied — the exact
//!   failure `AgentSession::session_scoped_approvals` exists to prevent, and the one measured on
//!   Codex's legacy dialect.
//! - **One cross-kind fallback for `deny`, in the safe direction.** A denial prefers `reject_once`
//!   and accepts `reject_always` when that is all that was offered. Refusing to deny because the
//!   only refusal on the menu is a *broader* refusal would leave the agent waiting on a question
//!   the human already answered "no" to. The loss is stated on [`Selection::widened`] so the
//!   caller can record it, rather than being silent.
//!
//! # The loss rule for `session`, stated as unknown rather than guessed (§4.4)
//!
//! v1 describes `allow_always` as "Allow this operation and remember the choice" and says nothing
//! about *for how long*, and `kind` is a hint besides. CADRE's `session` is bounded by
//! construction. So `session → allow_always` may be a **widening** — the agent may remember
//! forever — and v1 gives no way to find out. That is recorded here as unspecified rather than
//! resolved in either direction, because both readings are guesses and one of them silently grants
//! more than the human agreed to.

use agent_client_protocol::schema::v1::{
    PermissionOption, PermissionOptionId, PermissionOptionKind,
};
use cadre_adapter::ApprovalScope;

/// The `optionId` CADRE will send, plus what was lost getting there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    /// The option to name in `{"outcome":"selected","optionId":…}`.
    pub option_id: PermissionOptionId,
    /// The kind of the option actually chosen — which is **not always the kind that was asked
    /// for**; see [`Selection::widened`].
    pub kind: PermissionOptionKind,
    /// True when the chosen option is broader than the decision the human made: a `deny` answered
    /// with the only refusal on offer, `reject_always`.
    ///
    /// Carried rather than swallowed so the caller can put it in the event log. A denial that
    /// silently became a standing denial is a smaller harm than a silent standing *allow*, but it
    /// is still a decision nobody made.
    pub widened: bool,
}

/// Why no option could be selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionRefusal {
    /// The agent offered no option that means what the human decided.
    NoSuchOption { wanted: &'static str },
}

impl SelectionRefusal {
    /// The sentence a user sees. Names the *agent's* menu as the limit, because it is: nothing
    /// about this machine or this daemon would change the answer.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::NoSuchOption { wanted } => format!(
                "this agent offered no {wanted} option for that request, so CADRE has no reply \
                 that would mean it. The choices are the agent's to define, and it did not define \
                 this one."
            ),
        }
    }
}

/// Resolve a CADRE decision against the options this request offered.
///
/// `allow` plus a [`ApprovalScope`] is CADRE's whole vocabulary; the agent's `options` is the
/// whole of what can be said back. See the module header for the policy and its fallbacks.
///
/// # Errors
///
/// [`SelectionRefusal`] when the agent offered nothing that means the decision.
pub fn select(
    options: &[PermissionOption],
    allow: bool,
    scope: ApprovalScope,
) -> Result<Selection, SelectionRefusal> {
    let first = |kind: PermissionOptionKind| {
        options
            .iter()
            .find(|option| option.kind == kind)
            .map(|option| Selection {
                option_id: option.option_id.clone(),
                kind,
                widened: false,
            })
    };
    if allow {
        let (wanted, kind) = match scope {
            // No fallback: see the header. A downgraded `session` writes a standing rule into the
            // audit trail that the agent was never asked to keep.
            ApprovalScope::Session => ("\"allow and remember\"", PermissionOptionKind::AllowAlways),
            ApprovalScope::Once => ("\"allow once\"", PermissionOptionKind::AllowOnce),
        };
        return first(kind).ok_or(SelectionRefusal::NoSuchOption { wanted });
    }
    // A denial takes the narrow option when there is one and the broad one when there is not,
    // because the alternative is leaving the agent blocked on a question already answered.
    first(PermissionOptionKind::RejectOnce)
        .or_else(|| {
            first(PermissionOptionKind::RejectAlways).map(|selection| Selection {
                widened: true,
                ..selection
            })
        })
        .ok_or(SelectionRefusal::NoSuchOption {
            wanted: "\"reject\"",
        })
}

/// Can *this* request honour `scope: session` — i.e. did the agent offer an `allow_always`?
///
/// **The per-request answer `crates/cadre-adapter/src/contract.rs` left room for.** That module
/// documents `SessionCapability::SessionScopedApprovals { request_id }` as carrying an id every
/// implementation ignores, and names ACP as the reason it must eventually stop being ignored: "an
/// ACP agent's answer depends on whether *this* request offered an `allow_always` option — the
/// option set being the agent's to define".
#[must_use]
pub fn offers_session_scope(options: &[PermissionOption]) -> bool {
    options
        .iter()
        .any(|option| option.kind == PermissionOptionKind::AllowAlways)
}

/// The offered options as CADRE's `permission_request` payload carries them.
///
/// A client that cannot see the menu cannot choose from it, and §4.3 records that CADRE's event
/// (`{requestId, tool, input}` in all three existing adapters) has no place for one. The **typed**
/// field is Spec B's to add; this emits the same key and shape so the two meet rather than
/// collide, and so an ACP permission is answerable in the meantime.
#[must_use]
pub fn describe(options: &[PermissionOption]) -> serde_json::Value {
    serde_json::Value::Array(
        options
            .iter()
            .map(|option| {
                serde_json::json!({
                    "optionId": option.option_id.0.as_ref(),
                    "name": option.name,
                    // The wire spelling, from serde, rather than a second hand-written table.
                    "kind": serde_json::to_value(option.kind).unwrap_or(serde_json::Value::Null),
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(id: &str, kind: PermissionOptionKind) -> PermissionOption {
        PermissionOption::new(PermissionOptionId::new(id), format!("name of {id}"), kind)
    }

    fn full_menu() -> Vec<PermissionOption> {
        vec![
            option("a1", PermissionOptionKind::AllowOnce),
            option("a2", PermissionOptionKind::AllowAlways),
            option("r1", PermissionOptionKind::RejectOnce),
            option("r2", PermissionOptionKind::RejectAlways),
        ]
    }

    #[test]
    fn each_cadre_decision_picks_the_option_that_means_it() {
        let menu = full_menu();
        assert_eq!(
            select(&menu, true, ApprovalScope::Once)
                .unwrap()
                .option_id
                .0
                .as_ref(),
            "a1"
        );
        assert_eq!(
            select(&menu, true, ApprovalScope::Session)
                .unwrap()
                .option_id
                .0
                .as_ref(),
            "a2"
        );
        assert_eq!(
            select(&menu, false, ApprovalScope::Once)
                .unwrap()
                .option_id
                .0
                .as_ref(),
            "r1"
        );
    }

    /// **The `deny` × `session` cell.** CADRE's model allows it; ACP has `reject_always`. It is
    /// answered as an ordinary denial: the narrow refusal is preferred whenever it exists, because
    /// a standing denial nobody asked for is still a decision nobody made.
    #[test]
    fn a_session_scoped_denial_still_prefers_the_narrow_refusal() {
        let selected = select(&full_menu(), false, ApprovalScope::Session).unwrap();
        assert_eq!(selected.option_id.0.as_ref(), "r1");
        assert!(!selected.widened);
    }

    /// The one cross-kind fallback, and it announces itself.
    #[test]
    fn a_denial_widens_to_the_only_refusal_offered_and_says_so() {
        let menu = vec![
            option("a1", PermissionOptionKind::AllowOnce),
            option("r2", PermissionOptionKind::RejectAlways),
        ];
        let selected = select(&menu, false, ApprovalScope::Once).unwrap();
        assert_eq!(selected.option_id.0.as_ref(), "r2");
        assert!(
            selected.widened,
            "a broader refusal than the human chose must be recorded"
        );
    }

    /// **No downgrade in the other direction.** This is the whole reason the capability is
    /// per-request: `session` with no `allow_always` on the menu is refused, not silently turned
    /// into `allow_once`, because the audit trail would then hold a standing permission that was
    /// never applied.
    #[test]
    fn a_session_scoped_allow_is_refused_rather_than_downgraded() {
        let menu = vec![
            option("a1", PermissionOptionKind::AllowOnce),
            option("r1", PermissionOptionKind::RejectOnce),
        ];
        let refusal = select(&menu, true, ApprovalScope::Session).expect_err("nothing means this");
        assert_eq!(
            refusal,
            SelectionRefusal::NoSuchOption {
                wanted: "\"allow and remember\""
            }
        );
        assert!(
            refusal.message().contains("the agent's to define"),
            "{}",
            refusal.message()
        );
        // …and the same menu answers `once` perfectly well, so the refusal is about the scope and
        // not about the request.
        assert!(select(&menu, true, ApprovalScope::Once).is_ok());
    }

    /// An agent may offer an empty menu — the schema requires the array, not its contents.
    #[test]
    fn an_empty_menu_refuses_every_decision_rather_than_panicking() {
        for (allow, scope) in [
            (true, ApprovalScope::Once),
            (true, ApprovalScope::Session),
            (false, ApprovalScope::Once),
        ] {
            assert!(select(&[], allow, scope).is_err());
        }
    }

    /// Duplicate kinds are legal and the policy is "first in the agent's order" — asserted, so
    /// that a future refactor to a `HashMap` keyed on kind cannot silently reorder the menu.
    #[test]
    fn the_first_option_of_a_repeated_kind_wins_in_the_agents_own_order() {
        let menu = vec![
            option("second-choice", PermissionOptionKind::AllowOnce),
            option("also-allow-once", PermissionOptionKind::AllowOnce),
        ];
        assert_eq!(
            select(&menu, true, ApprovalScope::Once)
                .unwrap()
                .option_id
                .0
                .as_ref(),
            "second-choice"
        );
    }

    /// The per-request capability the adapter contract left room for.
    #[test]
    fn the_session_scope_capability_is_a_property_of_the_request_not_the_session() {
        assert!(offers_session_scope(&full_menu()));
        assert!(!offers_session_scope(&[option(
            "a1",
            PermissionOptionKind::AllowOnce
        )]));
        assert!(!offers_session_scope(&[]));
    }

    /// The menu has to reach the client, or nobody can pick from it. The `kind` spelling comes
    /// from serde so it cannot drift from the wire.
    #[test]
    fn the_offered_menu_is_described_for_a_client_that_has_to_render_it() {
        let described = describe(&[option("a1", PermissionOptionKind::AllowAlways)]);
        assert_eq!(
            described,
            serde_json::json!([{ "optionId": "a1", "name": "name of a1", "kind": "allow_always" }])
        );
    }
}
