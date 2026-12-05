//! The Claude helpers that outlived the Rust control-protocol driver.
//!
//! These were in `claude/adapter.rs`, which also held `ClaudeAdapter` and `ClaudeSdkSession` — the
//! driver that spoke the control protocol itself. That driver is gone (the Node host and the
//! vendor's Agent SDK replace it), but these are not driver code: the new
//! [`crate::claude_host`] driver and the PTY adapter both read them, and the question translation
//! is the only implementation of `AskUserQuestion` CADRE has.
//!
//! Kept in one file rather than scattered because they are one subject — **how CADRE talks to a
//! `claude` process, minus the protocol** — and because a reader looking for "what happened to the
//! old adapter" should find the answer here rather than in five places.

use std::collections::BTreeSet;

use cadre_protocol::generated::EventKind;
use serde_json::json;

pub use cadre_adapter::claude::claude_availability;

/// Stamp each row of an `mcp_status` roster with where its server was declared.
///
/// The normalizer cannot do this: it sees the frame and not the spawn request. The rule is by name
/// — a server CADRE named in `SpawnArgs.mcpServers` is `session`, anything else the CLI reports is
/// `vendor`. Under this adapter's `--setting-sources=` the second set is *usually* empty (measured:
/// user-scope `~/.claude.json` servers and a project `.mcp.json` are both excluded by it), but not
/// always — claude.ai connectors load independently of setting sources, and `cliArgs` may carry a
/// second `--mcp-config` — so the stamp is decided per row rather than assumed for the frame.
///
/// Any event that is not a roster passes through untouched.
pub(crate) fn stamp_mcp_origin(
    mut event: cadre_adapter::types::NormalizedEvent,
    session_mcp: &BTreeSet<String>,
) -> cadre_adapter::types::NormalizedEvent {
    if event.kind != EventKind::McpStatus {
        return event;
    }
    if let Some(servers) = event
        .data
        .get_mut("servers")
        .and_then(serde_json::Value::as_array_mut)
    {
        for server in servers {
            let ours = server
                .get("name")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|name| session_mcp.contains(name));
            server["origin"] = json!(if ours { "session" } else { "vendor" });
        }
    }
    event
}

/// The vendor tool that asks a person something rather than asking to do something.
pub(crate) const ASK_USER_QUESTION: &str = "AskUserQuestion";

/// One question as the vendor asked it, kept so an answer can be translated back.
///
/// **The labels are why this is retained.** The vendor's `answers` map is keyed by question *text*
/// and valued by option *label*, and CADRE's wire carries synthetic ids for both — so without the
/// asked shape an answer is a list of ids with nothing to resolve them against. `permission_request`
/// needs no equivalent because `allow`/`deny` carries no reference to anything in the ask.
#[derive(Clone, Debug)]
pub(crate) struct AskedQuestion {
    /// CADRE's synthetic id, `q0`, `q1`, …
    id: String,
    /// The vendor's question text, which is the key its `answers` map uses.
    text: String,
    header: Option<String>,
    multi: bool,
    /// `(synthetic id, vendor label, description, preview)`.
    options: Vec<AskedOption>,
}

#[derive(Clone, Debug)]
struct AskedOption {
    id: String,
    label: String,
    description: Option<String>,
    preview: Option<String>,
}

/// One `AskUserQuestion` ask, parsed, **beside the input it was parsed from**.
///
/// The original is kept rather than reconstructed from the parsed form. An answer is delivered as
/// the whole input with `answers` added, and rebuilding it from what this translation understood
/// would silently drop any field the vendor adds that CADRE does not read yet — turning a forward-
/// compatible payload into a lossy one at exactly the boundary that must not be.
#[derive(Clone, Debug)]
pub(crate) struct AskedQuestions {
    pub(crate) input: serde_json::Value,
    pub(crate) questions: Vec<AskedQuestion>,
}

/// Read one `AskUserQuestion` input, or say why it cannot be rendered.
///
/// Every field the mapping depends on is required here rather than defaulted. A defaulted read
/// produces a card with an empty prompt or a question with no options — something a person is asked
/// to answer and cannot — and the vendor renaming a field would reach a user as a blank box rather
/// than as an error naming the field.
///
/// Measured shape (`crates/cadre-claude-sdk/tests/live_questions.rs`, deleted in #1182):
///
/// ```json
/// { "questions": [ { "question": "Which auth method should we use?",
///                    "header": "Auth method",
///                    "multiSelect": false,
///                    "options": [ { "label": "OAuth", "description": "…" } ] } ] }
/// ```
pub(crate) fn asked_questions(input: &serde_json::Value) -> Result<AskedQuestions, String> {
    let questions = input
        .get("questions")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "its input carries no `questions` array".to_string())?;
    if questions.is_empty() {
        return Err("its `questions` array is empty".into());
    }
    let mut out = Vec::with_capacity(questions.len());
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (qi, question) in questions.iter().enumerate() {
        let text = question
            .get("question")
            .and_then(serde_json::Value::as_str)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| format!("question {qi} has no `question` text"))?;
        // **Two questions with the same text cannot both be answered.** The vendor's `answers` map
        // is keyed by that text, so one would silently overwrite the other and no encoding recovers
        // it. Refusing is the only honest outcome.
        if !seen.insert(text) {
            return Err(format!(
                "two of its questions have the same text ({text:?})"
            ));
        }
        let options = question
            .get("options")
            .and_then(serde_json::Value::as_array)
            .filter(|options| !options.is_empty())
            .ok_or_else(|| format!("question {qi} offers no options"))?;
        let mut parsed = Vec::with_capacity(options.len());
        for (oi, option) in options.iter().enumerate() {
            let label = option
                .get("label")
                .and_then(serde_json::Value::as_str)
                .filter(|l| !l.is_empty())
                .ok_or_else(|| format!("question {qi} option {oi} has no `label`"))?;
            parsed.push(AskedOption {
                id: format!("q{qi}o{oi}"),
                label: label.to_string(),
                description: string_field(option, "description"),
                // Optional, and measured *absent* on every option of a real ask even though the
                // tool schema carries it. A card must render an option that has none.
                preview: string_field(option, "preview"),
            });
        }
        out.push(AskedQuestion {
            id: format!("q{qi}"),
            text: text.to_string(),
            header: string_field(question, "header"),
            // Optional with a documented default of `false`, so absence is read rather than
            // refused — unlike the fields above, a missing `multiSelect` has an unambiguous
            // meaning.
            multi: question
                .get("multiSelect")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            options: parsed,
        });
    }
    Ok(AskedQuestions {
        input: input.clone(),
        questions: out,
    })
}

fn string_field(value: &serde_json::Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The `agent_question` payload for one parsed ask.
pub(crate) fn agent_question_data(request_id: &str, asked: &AskedQuestions) -> serde_json::Value {
    let questions: Vec<serde_json::Value> = asked
        .questions
        .iter()
        .map(|question| {
            let options: Vec<serde_json::Value> = question
                .options
                .iter()
                .map(|option| {
                    let mut out = serde_json::Map::new();
                    out.insert("id".into(), json!(option.id));
                    out.insert("label".into(), json!(option.label));
                    if let Some(description) = &option.description {
                        out.insert("description".into(), json!(description));
                    }
                    if let Some(preview) = &option.preview {
                        out.insert("preview".into(), json!(preview));
                    }
                    serde_json::Value::Object(out)
                })
                .collect();
            let mut out = serde_json::Map::new();
            out.insert("id".into(), json!(question.id));
            out.insert("prompt".into(), json!(question.text));
            if let Some(header) = &question.header {
                out.insert("header".into(), json!(header));
            }
            out.insert(
                "kind".into(),
                json!(if question.multi {
                    "multi_select"
                } else {
                    "select"
                }),
            );
            out.insert("options".into(), json!(options));
            // Always true for this vendor: the tool's own documentation states users can always
            // choose "Other" and supply custom text, so an adapter that reported otherwise would
            // remove a control the vendor guarantees.
            out.insert("allowOther".into(), json!(true));
            serde_json::Value::Object(out)
        })
        .collect();
    json!({
        "requestId": request_id,
        "vendorTool": ASK_USER_QUESTION,
        "questions": questions,
        // The vendor carries free text per question in `annotations`; CADRE's card has one box.
        "allowNotes": true,
    })
}

/// Build the vendor's `updated_input` for an answered question.
///
/// Every value here was measured against a live CLI rather than read off the tool schema; see
/// `crates/cadre-claude-sdk/tests/live_questions.rs` (deleted in #1182, readable in git history).
///
/// - `answers` is keyed by question **text** and valued by option **label**. CADRE's synthetic ids
///   never leave this function.
/// - A `multi_select` answer is a JSON **array**. A pre-joined string also works and the CLI passes
///   it through verbatim, but the values are the vendor's own labels: one containing a comma —
///   `"OAuth, SAML"` is ordinary text for a model to write — is indistinguishable from two
///   selections once joined, and no delimiter CADRE picks is safe against text CADRE does not
///   author. The array has none to collide with, and the CLI joins it for display itself.
/// - `notes` land on the **first** question's annotation, and the model is shown them inline with
///   that question's answer, so this is a visible attribution rather than a neutral delivery
///   detail. With the overwhelmingly common single-question ask it is exactly right.
pub(crate) fn answered_input(
    original: &serde_json::Value,
    asked: &AskedQuestions,
    answer: &cadre_adapter::contract::QuestionAnswer<'_>,
) -> serde_json::Value {
    let mut answers = serde_json::Map::new();
    for item in answer.answers {
        let Some(question) = asked.questions.iter().find(|q| q.id == item.question_id) else {
            continue;
        };
        let mut labels: Vec<String> = item
            .option_ids
            .iter()
            .filter_map(|id| question.options.iter().find(|o| o.id == *id))
            .map(|option| option.label.clone())
            .collect();
        // A custom answer travels as its literal text, beside any picks rather than instead of
        // them: "SSO, MFA and also SCIM-via-Okta" is a coherent thing to mean.
        if let Some(other) = item.other.filter(|other| !other.is_empty()) {
            labels.push(other.to_string());
        }
        if labels.is_empty() {
            continue;
        }
        let value = if question.multi {
            json!(labels)
        } else {
            // A single-select answered with several ids is not constructed here — the daemon
            // rejects it before this point — so taking the first is a fallback rather than a
            // silent narrowing.
            json!(labels.remove(0))
        };
        answers.insert(question.text.clone(), value);
    }

    let mut updated = original.clone();
    let Some(object) = updated.as_object_mut() else {
        // The input was an object when it was parsed into `asked`, so this is unreachable. Return
        // the original rather than inventing a shape: an answer that cannot be attached is better
        // sent as the unmodified input, which the CLI reads as "no option selected", than as a
        // structure the vendor has never seen.
        return updated;
    };
    object.insert("answers".into(), serde_json::Value::Object(answers));
    if let Some(notes) = answer.notes.filter(|notes| !notes.is_empty()) {
        if let Some(first) = asked.questions.first() {
            object.insert(
                "annotations".into(),
                json!({ first.text.clone(): { "notes": notes } }),
            );
        }
    }
    updated
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The measured `AskUserQuestion` input, as one ask.
    ///
    /// Field-for-field what a live CLI sent on 2026-09-04 (see
    /// `cadre-claude-sdk/tests/live_questions.rs`, deleted in #1182), including the absence of any
    /// `preview` — an invented one here would make the translation look proven against a shape the
    /// vendor does not actually send.
    fn measured_ask() -> serde_json::Value {
        json!({
            "tool_name": "AskUserQuestion",
            "requires_user_interaction": true,
            "input": { "questions": [
                {
                    "header": "Auth method",
                    "multiSelect": false,
                    "question": "Which auth method should we use?",
                    "options": [
                        { "label": "OAuth", "description": "Delegated authorization." },
                        { "label": "JWT", "description": "Self-issued signed tokens." },
                    ],
                },
                {
                    "header": "Features",
                    "multiSelect": true,
                    "question": "Which features should be enabled?",
                    "options": [
                        { "label": "SSO", "description": "Single sign-on." },
                        { "label": "MFA", "description": "Second factor." },
                        { "label": "SCIM", "description": "Provisioning." },
                    ],
                },
            ] },
        })
    }

    /// **Moved here when the driver was deleted, and it is the reason this module has tests at all.**
    /// `answered_input` and `asked_questions` survived; their coverage would otherwise have gone with
    /// the file they happened to live in.
    #[test]
    fn an_answer_is_keyed_by_question_text_and_valued_by_label() {
        let asked = asked_questions(&measured_ask()["input"]).expect("parses");
        let items = [
            cadre_adapter::contract::QuestionAnswerItem {
                question_id: "q0",
                option_ids: &["q0o0"],
                other: None,
            },
            cadre_adapter::contract::QuestionAnswerItem {
                question_id: "q1",
                option_ids: &["q1o0", "q1o1"],
                other: None,
            },
        ];
        let answer = cadre_adapter::contract::QuestionAnswer {
            answered: true,
            answers: &items,
            notes: Some("prefer PKCE"),
        };
        let out = answered_input(&asked.input, &asked, &answer);

        // Keyed by the vendor's question text. CADRE's synthetic ids never leave the adapter.
        assert_eq!(
            out["answers"]["Which auth method should we use?"],
            json!("OAuth")
        );
        // **An array, not a joined string.** Measured: both are accepted, and the array is chosen
        // because a label containing a comma — the vendor's text, not CADRE's — is
        // indistinguishable from two selections once joined.
        assert_eq!(
            out["answers"]["Which features should be enabled?"],
            json!(["SSO", "MFA"])
        );
        // Notes land on the first question, which is what the model is shown them beside.
        assert_eq!(
            out["annotations"]["Which auth method should we use?"]["notes"],
            json!("prefer PKCE")
        );
        // The original input survives: the questions the vendor sent are still there, so a field
        // this translation does not read is not dropped on the way back.
        assert_eq!(out["questions"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_label_containing_a_comma_survives_the_answer() {
        // The falsifying case for the array decision. Joined into a string this is indistinguishable
        // from two selections, and the model would be told the user picked something they did not.
        let input = json!({ "questions": [{
            "question": "Which?",
            "multiSelect": true,
            "options": [{ "label": "OAuth, SAML" }, { "label": "JWT" }],
        }] });
        let asked = asked_questions(&input).expect("parses");
        let items = [cadre_adapter::contract::QuestionAnswerItem {
            question_id: "q0",
            option_ids: &["q0o0"],
            other: None,
        }];
        let answer = cadre_adapter::contract::QuestionAnswer {
            answered: true,
            answers: &items,
            notes: None,
        };
        let out = answered_input(&asked.input, &asked, &answer);
        assert_eq!(out["answers"]["Which?"], json!(["OAuth, SAML"]));
    }

    #[test]
    fn a_custom_answer_travels_as_its_text_beside_any_picks() {
        let input = json!({ "questions": [{
            "question": "Which?",
            "multiSelect": true,
            "options": [{ "label": "SSO" }, { "label": "MFA" }],
        }] });
        let asked = asked_questions(&input).expect("parses");
        let items = [cadre_adapter::contract::QuestionAnswerItem {
            question_id: "q0",
            option_ids: &["q0o0"],
            other: Some("and SCIM via Okta"),
        }];
        let answer = cadre_adapter::contract::QuestionAnswer {
            answered: true,
            answers: &items,
            notes: None,
        };
        let out = answered_input(&asked.input, &asked, &answer);
        assert_eq!(
            out["answers"]["Which?"],
            json!(["SSO", "and SCIM via Okta"])
        );
    }
}
