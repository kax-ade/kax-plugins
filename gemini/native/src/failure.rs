//! What a person is told when an ACP call fails.
//!
//! # The defect this exists for, measured
//!
//! On an unauthenticated machine, `gemini --acp` 0.55.1 answers `session/prompt` with this
//! (captured verbatim, 2026-08-18, from a real `gemini`):
//!
//! ```text
//! {"jsonrpc":"2.0","id":3,"error":{"code":400,"message":
//!   "{\"error\":{\"message\":\"{\\n  \\\"error\\\": {\\n    \\\"code\\\": 400,\\n
//!      \\\"message\\\": \\\"API key not valid. Please pass a valid API key.\\\",\\n
//!      \\\"status\\\": \\\"INVALID_ARGUMENT\\\",\\n    \\\"details\\\": [ … ]\\n  }\\n}\\n\",
//!      \"code\":400,\"status\":\"\"}}"}}
//! ```
//!
//! The one sentence a person can act on — *"API key not valid. Please pass a valid API key."* —
//! is **three JSON encodings deep**: the JSON-RPC error's `message` is a JSON document whose
//! `error.message` is another JSON document whose `error.message` is the text. Stringifying the
//! envelope, which is what `error.to_string()` does, puts the whole blob in the transcript.
//!
//! This is the same defect class as #233 (`fix(adapter): show the codex error, not the frame
//! around it`), and the reasoning transfers unchanged: dig out the innermost human-readable
//! message, and keep an undecorated raw fallback so a shape this build cannot read still reaches
//! the user rather than being lost.
//!
//! It is worse here in one way, which is why the unwrapping loops rather than reading one fixed
//! path: Codex's nesting was one level deep and at a known key, and this one is a *chain* whose
//! depth is a property of however many services proxied the call.
//!
//! # Why the SDK's own `Display` cannot be used
//!
//! `agent_client_protocol::Error`'s `Display` is `message` followed by `": "` and the
//! pretty-printed `data`. Two problems, both measured rather than argued:
//!
//! - `message` is the blob above, verbatim;
//! - `data` for anything the driver runs through `ConnectionTo::spawn` is the SDK's own task
//!   wrapper, `{"spawned_at": "crates/cadre-acp/src/adapter.rs:NNN:NN", "data": …}` — so the
//!   rendered error ends with a source location inside *CADRE*, which reads as though CADRE
//!   crashed there.
//!
//! # Authentication is a diagnosis, not a flow
//!
//! `initialize` advertises `authMethods`, and CADRE deliberately never calls `authenticate`:
//!
//! - `oauth-personal` opens a browser **on the machine running the agent**, which is the daemon's.
//!   A viewer attached over the relay would pop a browser on a box they are not sitting at.
//! - Credentials are machine-scoped and CADRE is multi-human: a second person driving the session
//!   spends the machine owner's quota, and an in-app sign-in implies a per-user identity CADRE
//!   does not have.
//! - Claude and Codex are already delegated to — neither has a login flow CADRE drives. One vendor
//!   with one would be the inconsistency.
//!
//! Measured, and it is the argument's evidence rather than its decoration: calling
//! `authenticate` with `{"methodId":"gemini-api-key"}` on a machine with **no** API key answered
//! `{"jsonrpc":"2.0","id":3,"result":{}}` — success — and wrote `security.auth.selectedType` into
//! the user's global `~/.gemini/settings.json`. So an automatic `authenticate` would mutate the
//! user's configuration and prove nothing about whether the next prompt can work.
//!
//! What CADRE owes instead is the *diagnosis*: which agent, on which machine, and what to run.
//! [`authentication_help`] builds it from the agent's own advertised methods rather than from
//! advice this crate invented.
//!
//! # Where this could not go
//!
//! `VendorUnavailable.reason` — "human-readable, actionable, and the same sentence the spawn would
//! have failed with" — was the first candidate and does not fit. It is produced by
//! [`crate::executable::probe`], a synchronous pre-spawn check of whether `agy` exists.
//! Antigravity CLI 1.5.22 returns `AuthRequired` from `session/new` when signed out.
//! The historical Gemini CLI capture above returned its error from `session/prompt`.
//! Both reach the session event log, where CADRE can include the agent's login guidance.

use agent_client_protocol::schema::v1::AuthMethod;
use agent_client_protocol::{Error, ErrorCode};

/// How many times [`readable`] will unwrap a message that is itself a JSON document.
///
/// The measured chain is two deep. The bound exists because the depth is a property of whatever
/// proxied the call, not of this crate, and an unbounded loop over attacker-shaped input is a
/// worse bug than a truncated message.
const MAX_UNWRAP: usize = 8;

/// The sentence to show for an ACP failure.
///
/// Digs the innermost human-readable text out of the nesting described in this module's header,
/// then appends whatever readable detail the error's `data` carries.
///
/// # The fallback, and why it is *only* a fallback
///
/// A wall of JSON beats losing the error entirely. So a `message` this function cannot see into
/// is returned **verbatim and undecorated** rather than replaced with a summary: it stops being
/// the normal path without stopping being a path.
#[must_use]
pub fn readable(error: &Error) -> String {
    let mut text = unwrap_message(error.message.trim());
    if text.is_empty() {
        // A message the vendor left empty is schema-legal. The code's own name beats a blank
        // line, and `ErrorCode` spells the protocol's own ones ("Authentication required").
        text = code_name(error.code);
    }
    match detail(error) {
        Some(detail) if !detail.is_empty() && detail != text => format!("{text}: {detail}"),
        _ => text,
    }
}

/// Peel a message that is itself a JSON document until it stops being one.
fn unwrap_message(message: &str) -> String {
    let mut current = message.to_string();
    for _ in 0..MAX_UNWRAP {
        // Cheap guard before paying for a parse: an ordinary sentence is not JSON.
        if !current.starts_with('{') && !current.starts_with('"') {
            break;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&current) else {
            break;
        };
        let Some(inner) = human_message(&value) else {
            break;
        };
        let inner = inner.trim().to_string();
        if inner.is_empty() || inner == current {
            break;
        }
        current = inner;
    }
    current
}

/// The human-readable member of one decoded layer, or `None` when this build cannot see one.
///
/// `None` is what stops the peeling and leaves the raw JSON in place, which is the fallback.
///
/// # Why `error` is followed only when it is an **object**
///
/// Every layer measured on Gemini wraps the text in an `error` *object*, so descending is what
/// reaches the sentence. A string `error` is a different thing entirely: it is OAuth's shape,
/// `{"error":"invalid_grant","message":"Your credentials have expired"}`, where `error` is a
/// machine code and the sibling `message` is the sentence. Following it unconditionally returns
/// `invalid_grant` and throws the sentence away — which is the same defect as the envelope, one
/// layer in. (Raised by an independent review.)
fn human_message(value: &serde_json::Value) -> Option<String> {
    match value {
        // A JSON-encoded string: one layer of quoting and nothing else.
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Object(map) => {
            if let Some(nested) = map
                .get("error")
                .filter(|error| error.is_object())
                .and_then(human_message)
            {
                return Some(nested);
            }
            let string = |key: &str| map.get(key)?.as_str().map(ToOwned::to_owned);
            // The sibling sentence first, then a string `error` as the only thing left to say.
            string("message").or_else(|| string("error"))
        }
        _ => None,
    }
}

/// The readable part of an error's `data`, with the SDK's task wrapper stripped.
///
/// Two shapes are read and the rest is deliberately dropped rather than stringified:
///
/// - a plain string, which is the whole of what `data` says;
/// - `_errors`, an array of strings — Gemini's shape for `-32602 Invalid params`, measured as
///   `{"_errors":["Invalid enum value. Expected 'oauth-personal' | … , received 'x'"]}`. Without
///   it the user is told only "Invalid params", which names no parameter.
///
/// Anything else is dropped **because `readable` never loses the message it is decorating**: an
/// unreadable `data` printed in full is how `Display` produced the blob this module exists to
/// remove, and the sentence beside it is not improved by a wall of JSON after the colon.
fn detail(error: &Error) -> Option<String> {
    // `ConnectionTo::spawn` re-wraps a task's error as `{"spawned_at": …, "data": <original>}`.
    // Descending first is what keeps a CADRE source location out of the user's transcript.
    let data = error.data.as_ref()?;
    let data = match data.get("spawned_at") {
        Some(_) => data.get("data")?,
        None => data,
    };
    match data {
        serde_json::Value::String(text) => Some(text.trim().to_string()),
        serde_json::Value::Object(map) => {
            let entries = map.get("_errors")?.as_array()?;
            let joined: Vec<&str> = entries
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect();
            (!joined.is_empty()).then(|| joined.join("; "))
        }
        _ => None,
    }
}

/// The protocol's own name for a code, for an error whose `message` was empty.
fn code_name(code: ErrorCode) -> String {
    match code {
        ErrorCode::AuthRequired => "authentication required".to_owned(),
        other => format!("the agent failed with error {}", i32::from(other)),
    }
}

/// Does this failure look like one credentials would have prevented?
///
/// **Two signals, because v1 defines one and Gemini uses neither.** ACP has `-32000
/// AuthRequired` and says an agent "should" answer with it; `gemini` 0.55.1 answers the
/// upstream HTTP status instead — measured as `code: 400`, message *"API key not valid. Please
/// pass a valid API key."* So the code is checked, and then the text, and the text is checked
/// **after** [`readable`] has unwrapped it, since the phrase is buried three encodings deep in
/// the raw one.
///
/// Deliberately conservative in one direction and not the other: a false positive adds a
/// paragraph naming the agent's login methods to an error that is already shown in full, and a
/// false negative leaves a first-run user with "API key not valid" and no idea what to do about
/// it. The first is noise; the second is the gap.
///
/// # The phrase list, and the two ways it was wrong
///
/// A review found both directions at once, and the fix is the same idea from both ends: match on
/// **what the phrase is about**, not on one vendor's exact wording.
///
/// - Too narrow: `"api key not valid"` does not match *"API key is not valid"*, *"No API key was
///   provided"*, *"authentication failed"*, *"login required"* or a bare `401 Unauthorized`. Every
///   one of those is the first-run gap in a wording Gemini could ship tomorrow — and it already
///   ignores the `-32000` the protocol reserves for exactly this, so the wording is all there is.
///   So an "api key" mention is paired with *any* of the words that make it a problem, rather than
///   with one fixed sentence.
/// - Too broad: a bare `"credentials"` matched things that are not about signing in — *"credentials
///   must be an object"*, or an MCP server's own credential error arriving through `data._errors`,
///   which this reads because it classifies the **decorated** text. It is gone; the words that
///   remain each mean the user, not a field.
#[must_use]
pub fn needs_authentication(error: &Error) -> bool {
    if error.code == ErrorCode::AuthRequired {
        return true;
    }
    let text = readable(error).to_lowercase();
    // An API key mentioned *and* something wrong with it. Split from the list below because
    // "api key" alone appears in ordinary prose ("set the api key in settings") and the fault
    // words alone appear everywhere.
    let about_a_key = ["api key", "api_key", "apikey"]
        .iter()
        .any(|key| text.contains(key))
        && [
            "not valid",
            "invalid",
            "expired",
            "missing",
            "no api key",
            "required",
            "not set",
        ]
        .iter()
        .any(|fault| text.contains(fault));
    about_a_key
        || [
            "authentication required",
            "authentication failed",
            "not authenticated",
            "unauthenticated",
            "unauthorized",
            "auth required",
            "login required",
            "please sign in",
            "please log in",
            "please login",
            "sign in to",
            // Each of these names *the user's* credentials rather than a field called
            // `credentials`. A bare "credentials" matched an MCP server's own config error, which
            // is why the word never appears here alone.
            "credentials have expired",
            "credentials expired",
            "expired credentials",
            "invalid credentials",
            "no credentials",
            "missing credentials",
        ]
        .iter()
        .any(|needle| text.contains(needle))
}

/// The paragraph a person needs when a call failed for want of credentials.
///
/// Built from the agent's **own** `authMethods` rather than from advice this crate invented, so a
/// method Gemini adds tomorrow is named tomorrow without a CADRE release. `label` is the vendor's
/// display name and `command` the executable, because "which agent, on which machine, what to
/// run" is the whole content: the machine is the one this daemon is on, and the fix is that
/// agent's own login flow.
///
/// An agent that advertised **no** methods still gets a sentence: it has told us nothing, so we
/// say the run failed for want of credentials and name the command, which is strictly better than
/// the silence the alternative would produce.
#[must_use]
pub fn authentication_help(label: &str, command: &str, methods: &[AuthMethod]) -> String {
    let mut help = format!(
        "{label} has no usable credentials on this machine — the machine running the CADRE \
         daemon, not the one you are looking at. CADRE does not sign you in: run `{command}` \
         there and complete its own login, then start the session again."
    );
    if methods.is_empty() {
        return help;
    }
    help.push_str("\n\nThe agent says it accepts: ");
    let listed: Vec<String> = methods
        .iter()
        .map(|method| {
            let id = method.id().0.as_ref();
            let name = method.name();
            // The id is what `authenticate` would name and what the agent's own docs use; the
            // name is what a person recognises. Both, because neither alone is enough to search.
            if name.is_empty() {
                id.to_owned()
            } else {
                format!("{name} ({id})")
            }
        })
        .collect();
    help.push_str(&listed.join(", "));
    help.push('.');
    help
}

/// The whole message for a failed ACP call: the readable sentence, plus the credential diagnosis
/// when the failure looks like one credentials would have prevented.
///
/// One function rather than two calls at each site because the two must not drift: an error that
/// [`needs_authentication`] recognises but whose help is never appended is exactly the gap this
/// replaces, and a site that appends help to an error that did not need it is noise.
///
/// The help goes **after** the vendor's own sentence and separated by a blank line: the vendor
/// said what failed, CADRE says what to do about it, and a reader who already knows can stop at
/// the first line.
#[must_use]
pub fn explain(error: &Error, label: &str, command: &str, methods: &[AuthMethod]) -> String {
    let text = readable(error);
    if !needs_authentication(error) {
        return text;
    }
    format!("{text}\n\n{}", authentication_help(label, command, methods))
}

/// Is this failure just CADRE's own `session/cancel` arriving back as a rejection?
///
/// **Not an error the user should see.** v1 lets an agent end a cancelled prompt either as a
/// `PromptResponse` with `stopReason: cancelled` or by rejecting the request with `-32800`, and
/// the two mean the same thing: the turn ended because somebody asked it to. Writing "Request
/// cancelled" into the transcript as an `error` reports a fault where the contract says the
/// outcome is the one the caller wanted — `AgentSession::interrupt` is documented as answering
/// `Ok` for a turn that had already finished, for the same reason.
///
/// It only became reachable when the prompt's failure stopped being propagated: before that, this
/// error tore the connection down instead. (Raised by an independent review, which caught the new
/// path swallowing the distinction.)
#[must_use]
pub fn is_cancellation(error: &Error) -> bool {
    error.code == ErrorCode::RequestCancelled
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::schema::v1::AuthMethodAgent;
    use serde_json::json;

    /// The **exact** frame a real `gemini --acp` 0.55.1 returned for `session/prompt` on this
    /// unauthenticated machine, reproduced as the SDK decodes it. Kept verbatim rather than
    /// simplified: the defect is the *nesting*, so a tidied fixture would test a shape that never
    /// occurred.
    fn live_unauthenticated_prompt_failure() -> Error {
        let innermost = "{\n  \"error\": {\n    \"code\": 400,\n    \"message\": \"API key not \
                         valid. Please pass a valid API key.\",\n    \"status\": \
                         \"INVALID_ARGUMENT\",\n    \"details\": [\n      {\n        \"@type\": \
                         \"type.googleapis.com/google.rpc.ErrorInfo\",\n        \"reason\": \
                         \"API_KEY_INVALID\",\n        \"domain\": \"googleapis.com\"\n      }\n \
                            ]\n  }\n}\n";
        let middle = json!({ "error": { "message": innermost, "code": 400, "status": "" } });
        Error::new(400, middle.to_string())
    }

    #[test]
    fn the_sentence_a_person_can_act_on_survives_three_layers_of_json() {
        let rendered = readable(&live_unauthenticated_prompt_failure());
        assert_eq!(rendered, "API key not valid. Please pass a valid API key.");
    }

    /// The SDK re-wraps a spawned task's error with the **CADRE** source location that spawned
    /// it. Rendering that reads as though CADRE crashed there, so it is stripped — and whatever
    /// the vendor actually put in `data` is still read from underneath it.
    #[test]
    fn the_sdks_task_wrapper_does_not_put_a_cadre_source_location_in_the_transcript() {
        let error = live_unauthenticated_prompt_failure().data(json!({
            "spawned_at": "crates/cadre-acp/src/adapter.rs:275:36",
            "data": null,
        }));
        let rendered = readable(&error);
        assert_eq!(rendered, "API key not valid. Please pass a valid API key.");
        assert!(!rendered.contains("adapter.rs"), "{rendered}");
    }

    /// Gemini's `-32602`, measured: the message names no parameter and the explanation is in
    /// `data._errors`. Dropping it leaves "Invalid params" and nothing to fix.
    #[test]
    fn the_detail_that_names_the_bad_parameter_reaches_the_user() {
        let error = Error::new(-32602, "Invalid params").data(json!({
            "_errors": ["Invalid enum value. Expected 'oauth-personal' | 'gemini-api-key', received 'nope'"],
        }));
        assert_eq!(
            readable(&error),
            "Invalid params: Invalid enum value. Expected 'oauth-personal' | 'gemini-api-key', \
             received 'nope'"
        );
    }

    /// A shape this build cannot see into still reaches the user, verbatim and undecorated.
    /// A wall of JSON beats a lost error; it just stops being the normal path.
    #[test]
    fn an_unreadable_message_is_kept_rather_than_replaced() {
        let error = Error::new(500, r#"{"somethingNew":{"deep":true}}"#);
        let rendered = readable(&error);
        assert_eq!(rendered, r#"{"somethingNew":{"deep":true}}"#);
        assert!(
            serde_json::from_str::<serde_json::Value>(&rendered).is_ok(),
            "the fallback must stay parseable as the JSON it is"
        );
    }

    /// An unreadable `data` is dropped rather than appended, which is the other half of the same
    /// rule: `readable` never loses the sentence it is decorating, and a blob after the colon is
    /// the very defect this module removes.
    #[test]
    fn an_unreadable_data_is_dropped_rather_than_stringified_beside_the_message() {
        let error = Error::new(500, "the agent gave up").data(json!({ "trace": [1, 2, 3] }));
        assert_eq!(readable(&error), "the agent gave up");
    }

    /// An empty message is schema-legal, and a blank transcript line says nothing. v1's own
    /// `-32000` has a name, so it is used.
    #[test]
    fn an_empty_message_falls_back_to_the_protocols_name_for_the_code() {
        assert_eq!(readable(&Error::new(-32000, "")), "authentication required");
        assert_eq!(
            readable(&Error::new(-32099, "")),
            "the agent failed with error -32099"
        );
    }

    /// **The case this whole module exists for.** v1 defines `-32000`; the agent measured here
    /// answers `400` with prose. Both have to be recognised, or a first-run user gets a
    /// vendor sentence and no fix.
    #[test]
    fn both_the_protocols_auth_code_and_the_vendors_prose_are_recognised() {
        assert!(needs_authentication(&Error::new(-32000, "")));
        assert!(needs_authentication(&live_unauthenticated_prompt_failure()));
    }

    /// The peel goes all the way to the sentence rather than stopping at an intermediate layer.
    ///
    /// Worth its own assertion because "unwrapped once" also passes
    /// [`the_sentence_a_person_can_act_on_survives_three_layers_of_json`]'s *shape* while still
    /// handing the reader a JSON document: what distinguishes them is that nothing of the
    /// envelope's punctuation survives.
    #[test]
    fn nothing_of_the_envelope_survives_into_the_rendered_sentence() {
        let rendered = readable(&live_unauthenticated_prompt_failure());
        for fragment in ['{', '}', '\\'] {
            assert!(
                !rendered.contains(fragment),
                "{fragment} left in: {rendered}"
            );
        }
        assert!(!rendered.contains("INVALID_ARGUMENT"), "{rendered}");
    }

    /// A message nested deeper than the bound stops rather than looping, and returns the deepest
    /// layer it reached: a truncated message still beats a lost one.
    ///
    /// Only two layers past the bound, because each one **escapes** the last — the fixture's own
    /// length doubles per layer, and a loop to `MAX_UNWRAP * 4` builds a multi-gigabyte string
    /// before the function under test is ever called. (Measured: the first version of this test
    /// hung the suite.)
    #[test]
    fn a_message_nested_past_the_bound_stops_rather_than_looping() {
        let mut nested = json!({ "error": { "message": "the floor" } }).to_string();
        for _ in 0..(MAX_UNWRAP + 2) {
            nested = json!({ "error": { "message": nested } }).to_string();
        }
        let rendered = readable(&Error::new(500, nested));
        assert!(
            rendered.starts_with('{'),
            "the bound was hit, so a layer is still showing"
        );
        assert_ne!(
            rendered, "the floor",
            "the bound must stop short of the floor"
        );
    }

    #[test]
    fn an_ordinary_failure_is_not_blamed_on_credentials() {
        assert!(!needs_authentication(&Error::new(
            -32603,
            "the model is overloaded"
        )));
        assert!(!needs_authentication(&Error::new(
            -32800,
            "Request cancelled"
        )));
    }

    /// **OAuth's shape, where `error` is a machine code and the sentence is beside it.** Following
    /// `error` unconditionally returns `invalid_grant` and throws the sentence away — and the
    /// diagnosis with it, since the phrase that identifies a credentials failure is in the part
    /// that was discarded. (Raised by an independent review.)
    #[test]
    fn a_machine_code_under_error_does_not_displace_the_sentence_beside_it() {
        let error = Error::new(
            401,
            json!({ "error": "invalid_grant", "message": "Your credentials have expired" })
                .to_string(),
        );
        assert_eq!(readable(&error), "Your credentials have expired");
        assert!(
            needs_authentication(&error),
            "the diagnosis rides on the text that was lost"
        );
    }

    /// A string `error` with nothing beside it is still the only thing said, so it is still shown.
    #[test]
    fn a_machine_code_alone_is_shown_rather_than_left_as_json() {
        assert_eq!(
            readable(&Error::new(401, r#"{"error":"invalid_grant"}"#)),
            "invalid_grant"
        );
    }

    /// The wordings a vendor could ship tomorrow for the same first-run failure. Each one is the
    /// whole gap this fix exists to close, so a phrase list that only knows Gemini's exact
    /// sentence is the gap with an extra step. (Raised by an independent review.)
    #[test]
    fn the_same_failure_in_other_words_is_still_recognised() {
        for wording in [
            "API key is not valid",
            "No API key was provided",
            "The API key is missing",
            "authentication failed",
            "login required",
            "401 Unauthorized",
            "You are not authenticated. Please sign in to continue.",
        ] {
            assert!(
                needs_authentication(&Error::new(400, wording)),
                "missed: {wording}"
            );
        }
    }

    /// …and the other direction, which the same review found: a field named `credentials` is not a
    /// person who has not signed in. These arrive through `data._errors`, which the classifier
    /// reads because it works on the **decorated** text.
    ///
    /// The review also offered *"invalid credentials field in the manifest"*, and that one is
    /// **not** asserted, deliberately: excluding it would mean dropping `"invalid credentials"`,
    /// which is the single most common way a real login failure is worded. Between an occasional
    /// extra paragraph on a config error and losing the diagnosis on the canonical login error,
    /// this module errs the way its header says it does.
    #[test]
    fn a_field_that_merely_says_credentials_is_not_a_login_problem() {
        for wording in [
            "credentials must be an object",
            "failed to load AWS credentials for MCP server",
        ] {
            let error = Error::new(-32602, "Invalid params").data(json!({ "_errors": [wording] }));
            assert!(
                !needs_authentication(&error),
                "false positive on: {wording}"
            );
        }
    }

    fn method(id: &str, name: &str) -> AuthMethod {
        AuthMethod::Agent(AuthMethodAgent::new(id.to_owned(), name))
    }

    /// The help names the agent's **own** methods, so a method the vendor adds is named without a
    /// CADRE release — and it points at the machine the daemon runs on, which is the one a relay
    /// viewer does not have in front of them.
    #[test]
    fn the_help_names_the_agents_own_methods_and_the_machine_that_needs_them() {
        let help = authentication_help(
            "Gemini CLI",
            "gemini",
            &[
                method("oauth-personal", "Log in with Google"),
                method("vertex-ai", "Vertex AI"),
            ],
        );
        assert!(help.contains("Gemini CLI"), "{help}");
        assert!(help.contains("`gemini`"), "{help}");
        assert!(
            help.contains("the machine running the CADRE daemon"),
            "{help}"
        );
        assert!(
            help.contains("Log in with Google (oauth-personal)"),
            "{help}"
        );
        assert!(help.contains("Vertex AI (vertex-ai)"), "{help}");
    }

    /// An agent that advertised nothing still gets a fix to try. Saying nothing because the agent
    /// said nothing is how the gap this replaces was produced.
    #[test]
    fn an_agent_that_advertised_no_methods_still_gets_an_actionable_sentence() {
        let help = authentication_help("Gemini CLI", "gemini", &[]);
        assert!(help.contains("`gemini`"), "{help}");
        assert!(!help.contains("accepts:"), "{help}");
    }

    /// **The end-to-end shape of the fix**, on the exact frame the live agent produced: the
    /// vendor's sentence first, then what to do about it, and none of the envelope in between.
    #[test]
    fn the_live_first_run_failure_becomes_a_sentence_and_a_fix() {
        let explained = explain(
            &live_unauthenticated_prompt_failure(),
            "Gemini CLI",
            "gemini",
            &[method("oauth-personal", "Log in with Google")],
        );
        let mut lines = explained.lines();
        assert_eq!(
            lines.next(),
            Some("API key not valid. Please pass a valid API key.")
        );
        assert_eq!(lines.next(), Some(""), "the fix is its own paragraph");
        assert!(explained.contains("run `gemini`"), "{explained}");
        assert!(
            explained.contains("Log in with Google (oauth-personal)"),
            "{explained}"
        );
    }

    /// A failure credentials would not have prevented is **not** decorated with a login
    /// paragraph. The two halves of `explain` have to stay coupled in both directions, or every
    /// transient error grows advice that does not apply to it.
    #[test]
    fn an_ordinary_failure_is_explained_without_a_login_paragraph() {
        let error = Error::new(-32603, "the model is overloaded");
        let explained = explain(&error, "Gemini CLI", "gemini", &[method("x", "X")]);
        assert_eq!(explained, "the model is overloaded");
    }

    /// **A turn CADRE itself cancelled is not a fault.** This only became reachable when the
    /// prompt's failure stopped being propagated — before that it tore the connection down — and
    /// the new path would otherwise write "Request cancelled" into the transcript as an error
    /// every time somebody pressed interrupt. (Raised by an independent review.)
    #[test]
    fn a_cancelled_turn_is_told_apart_from_a_failed_one() {
        assert!(is_cancellation(&Error::new(-32800, "Request cancelled")));
        assert!(!is_cancellation(&Error::new(
            -32603,
            "the model is overloaded"
        )));
        assert!(!is_cancellation(&live_unauthenticated_prompt_failure()));
    }
}
