//! `args.cliArgs` — the caller's argv escape hatch — as the Agent SDK's `extraArgs` record.
//!
//! # Why a mapping, and why it refuses rather than trims
//!
//! `cliArgs` is an argv **array**. The SDK takes no array: its `extraArgs` is a
//! `Record<string, string | null>` keyed by flag name **without** the leading `--`, with `null` for
//! a flag that carries no value. The SDK (0.3.287, read from its bundled `sdk.mjs`) writes each
//! entry back as `--key` (for `null`), `--key=value` (for a value of more than one character that
//! starts with `-`), or `--key value` (otherwise), **after** its own flags. The one thing it writes
//! after them is its `settings` option, merged into the same record — and this driver sends none.
//!
//! A record cannot say everything an array can. A repeated key, a short flag, a positional and the
//! end-of-options marker have no spelling in it. When the array contains one of those the **whole
//! spawn is refused**, naming the token: forwarding the rest would run a command line the caller did
//! not ask for. That is the rule `cadre_protocol::binding::reserved_cli_flag` already applies to a
//! reserved flag, and it is applied here for the same reason.
//!
//! # What the record does not keep
//!
//! **Flag order.** `serde_json::Map` is sorted by key in this build (the `preserve_order` feature
//! is off), so the record reaches the host in key order rather than the caller's. A flag and its
//! value stay together, because they are one entry. Repeated keys are refused, so no "last
//! occurrence wins" rule can be changed by the reordering.
//!
//! # A value that starts with `-`
//!
//! `--model -x` is read as `{model: "-x"}`: a token after a `--flag` that does not itself start
//! with `--` is that flag's value. The array cannot say whether `-x` was meant as a value or as a
//! short flag after a boolean one, and this does not guess. The consequence for the second reading
//! is visible rather than silent: `--verbose -p` becomes `{verbose: "-p"}`, which the SDK writes as
//! `--verbose=-p`.

use serde_json::{Map, Value};

/// The `SpawnOptions.args` key this module reads.
pub const CLI_ARGS: &str = "cliArgs";

/// Map an argv array to the SDK's `extraArgs` record, or say which token cannot be mapped.
///
/// Pure: no I/O, no environment. The `Err` is a sentence for a person and names the token.
///
/// # Errors
///
/// When any token cannot be expressed as a record entry: a repeated key, a short flag or cluster,
/// a positional with no flag before it, a lone `--`, or a `--=value` with no flag name.
pub fn cli_args_to_extra_args(args: &[String]) -> Result<Map<String, Value>, String> {
    let mut record = Map::new();
    let mut index = 0;
    /*
      Whether the previous iteration *took* a value. It decides which true thing to say about a
      token that follows no flag of its own: after a value, the token is a second value for a flag
      that already has one, and saying "no --flag before it" would be false. That shape is a
      variadic flag (`--add-dir a b`, `--allowedTools Bash Edit`), which the old driver passed
      verbatim and the record's one-value-per-flag rule cannot carry — the caller needs to hear
      *that*, because it names the limit they can work around. (Raised by an independent review.)
    */
    let mut took_value = false;
    while let Some(token) = args.get(index) {
        index += 1;
        if token == "--" {
            return Err(refusal(
                token,
                "it is the end-of-options marker, which the SDK's extraArgs cannot carry",
            ));
        }
        let Some(body) = token.strip_prefix("--") else {
            let why = if token.len() > 1 && token.starts_with('-') {
                "it is a short flag, and the SDK's extraArgs only carries --long flags"
            } else if took_value {
                "it looks like a second value for the flag before it: the SDK's extraArgs holds \
                 one value per flag, so a variadic flag (--add-dir a b) cannot be expressed"
            } else {
                "it is a positional argument with no --flag before it"
            };
            return Err(refusal(token, why));
        };
        took_value = false;
        let (key, value) = match body.split_once('=') {
            Some((key, value)) => {
                /*
                  **An attached value counts as taken, exactly as a spaced one does.** Otherwise
                  `["--add-dir=a", "b"]` reports that `b` has "no --flag before it" while the
                  equivalent `["--add-dir", "a", "b"]` correctly reports an unrepresentable second
                  value — the same input shape, two different explanations, and the wrong one names
                  a cause that is not there. Both still refuse the whole spawn; only the sentence
                  differed. (Raised by an independent review.)
                */
                took_value = true;
                (key, Value::String(value.to_owned()))
            }
            None => match args.get(index) {
                Some(next) if !next.starts_with("--") => {
                    index += 1;
                    took_value = true;
                    (body, Value::String(next.clone()))
                }
                _ => (body, Value::Null),
            },
        };
        if key.is_empty() {
            return Err(refusal(token, "it names no flag"));
        }
        if record.contains_key(key) {
            return Err(refusal(
                token,
                "the flag appears more than once, and the SDK's extraArgs holds one value per flag",
            ));
        }
        record.insert(key.to_owned(), value);
    }
    Ok(record)
}

/// The `extraArgs` record for a spawn's `args`, `None` when it carries none.
///
/// **`cliArgs` that is present but not an array is ignored — a silent drop.** That is the
/// behaviour before this mapping existed and a caller may depend on it; it matches
/// `reserved_cli_flag`, which also scans nothing unless `cliArgs` is an array. Nothing reports the
/// drop.
///
/// An array with a non-string element is refused, naming the element.
///
/// # Errors
///
/// A non-string element, or any token [`cli_args_to_extra_args`] refuses.
pub fn extra_args_for_spawn(
    args: &Map<String, Value>,
) -> Result<Option<Map<String, Value>>, String> {
    let Some(Value::Array(items)) = args.get(CLI_ARGS) else {
        return Ok(None);
    };
    let mut tokens = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::String(token) => tokens.push(token.clone()),
            other => {
                return Err(format!(
                    "args.cliArgs cannot be passed to Claude: element {other} is not a string. \
                     The spawn was refused rather than run with part of the command line."
                ));
            }
        }
    }
    cli_args_to_extra_args(&tokens).map(Some)
}

fn refusal(token: &str, why: &str) -> String {
    format!(
        "args.cliArgs cannot be passed to Claude: {token:?} — {why}. The spawn was refused rather \
         than run with part of the command line."
    )
}

/// `claude` flags that let the CLI **approve tool calls itself**, so CADRE's `canUseTool` gate is
/// never asked about them (#893).
///
/// Not reserved: DESIGN.md §10 leaves them to the binding owner, and refusing them would break a
/// deliberate choice. They are *reported* instead, because one of them is invisible otherwise:
/// `--allowedTools` self-approves the tools it names while the resolved mode still reads `default`,
/// so the resolved-mode report (`session.rs`'s `gate_disabled_report`) never fires for it.
///
/// `--allow-dangerously-skip-permissions` is absent on purpose: it makes bypass *available* to a
/// later mode switch, and every mode switch on this path is CADRE's own.
///
/// Restored from the deleted control-protocol driver (`fe2c71c3^`,
/// `crates/cadre-adapter/src/claude/adapter.rs`), which emitted this report and whose port dropped it.
const SELF_APPROVING_CLI_FLAGS: &[&str] = &[
    "--allowedTools",
    "--allowed-tools",
    "--dangerously-skip-permissions",
];

/// Flags naming a permission **mode**: self-approving only for some values.
const PERMISSION_MODE_CLI_FLAGS: &[&str] = &["--permission-mode", "--inherit-permission-mode"];

/// Modes under which the CLI still asks (or denies) rather than approving on its own. Anything
/// else — `acceptEdits`, `auto`, `bypassPermissions`, a mode newer than this list, or no value at
/// all — is reported, so an unfamiliar mode in a caller's flags is loud rather than trusted.
///
/// This is deliberately the opposite policy from `session.rs`'s `UNGATED_PERMISSION_MODES`, which
/// judges the mode the CLI *resolved*: a flag here is something a caller chose to pass, so an
/// unknown value is worth naming.
const ASKING_PERMISSION_MODES: &[&str] = &["default", "manual", "plan", "dontAsk"];

/// The self-approving flags in this spawn's `cliArgs`, in order, each once. Matches a bare flag
/// and its `--flag=value` spelling; a mode flag counts only when its value is not an asking mode.
fn self_approving_cli_flags(args: &Map<String, Value>) -> Vec<&'static str> {
    let mut found = Vec::new();
    let Some(args) = args.get(CLI_ARGS).and_then(Value::as_array) else {
        return found;
    };
    let args: Vec<&str> = args.iter().filter_map(Value::as_str).collect();
    for (index, arg) in args.iter().enumerate() {
        let (name, attached) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (*arg, None),
        };
        let flag = if let Some(flag) = SELF_APPROVING_CLI_FLAGS.iter().find(|f| **f == name) {
            Some(*flag)
        } else if let Some(flag) = PERMISSION_MODE_CLI_FLAGS.iter().find(|f| **f == name) {
            let value = attached.or_else(|| args.get(index + 1).copied());
            (!value.is_some_and(|v| ASKING_PERMISSION_MODES.contains(&v))).then_some(*flag)
        } else {
            None
        };
        if let Some(flag) = flag {
            if !found.contains(&flag) {
                found.push(flag);
            }
        }
    }
    found
}

/// The error event text for [`self_approving_cli_flags`], or `None` when there are none.
pub fn self_approving_cli_args_message(args: &Map<String, Value>) -> Option<String> {
    let flags = self_approving_cli_flags(args);
    if flags.is_empty() {
        return None;
    }
    Some(format!(
        "this Claude session was started with {} in its CLI arguments, which lets the CLI approve \
         some tool calls itself; CADRE does not see or gate those",
        flags.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_owned()).collect()
    }

    fn map(args: &[&str]) -> Result<Value, String> {
        cli_args_to_extra_args(&strings(args)).map(Value::Object)
    }

    fn spawn_args(cli_args: Value) -> Map<String, Value> {
        let mut args = Map::new();
        args.insert(CLI_ARGS.into(), cli_args);
        args
    }

    #[test]
    fn an_attached_value_maps_to_its_key() {
        assert_eq!(map(&["--model=opus"]), Ok(json!({ "model": "opus" })));
        // An empty attached value is still a value, not a bare flag.
        assert_eq!(map(&["--model="]), Ok(json!({ "model": "" })));
    }

    #[test]
    fn a_spaced_value_maps_to_its_key() {
        assert_eq!(map(&["--model", "opus"]), Ok(json!({ "model": "opus" })));
    }

    #[test]
    fn a_bare_flag_maps_to_null() {
        assert_eq!(map(&["--verbose"]), Ok(json!({ "verbose": null })));
        // Followed by another long flag, it is still bare: the next token is not its value.
        assert_eq!(
            map(&["--verbose", "--model", "opus"]),
            Ok(json!({ "verbose": null, "model": "opus" }))
        );
    }

    #[test]
    fn a_value_starting_with_a_dash_survives() {
        assert_eq!(map(&["--model", "-x"]), Ok(json!({ "model": "-x" })));
        assert_eq!(map(&["--model=-x"]), Ok(json!({ "model": "-x" })));
    }

    #[test]
    fn an_empty_array_is_an_empty_record() {
        assert_eq!(map(&[]), Ok(json!({})));
    }

    /// Every refusal names the token, so a person knows which one to rephrase.
    fn refused(args: &[&str], token: &str) {
        let err = map(args).expect_err(&format!("{args:?} must be refused"));
        assert!(
            err.contains(&format!("{token:?}")),
            "{args:?}: the refusal must name {token:?}: {err}"
        );
        assert!(err.contains("refused"), "{err}");
    }

    #[test]
    fn a_repeated_key_is_refused() {
        refused(&["--add-dir", "a", "--add-dir", "b"], "--add-dir");
        refused(&["--add-dir=a", "--add-dir"], "--add-dir");
    }

    #[test]
    fn a_short_flag_or_cluster_is_refused() {
        refused(&["-p"], "-p");
        refused(&["-dc"], "-dc");
        refused(&["--model=opus", "-p"], "-p");
    }

    #[test]
    fn a_positional_with_no_flag_before_it_is_refused() {
        refused(&["hello"], "hello");
        refused(&["--model=opus", "hello"], "hello");
        refused(&["--model", "opus", "hello"], "hello");
        refused(&["-"], "-");
    }

    /// **An attached value is a taken value.** `["--add-dir=a", "b"]` is the same shape as
    /// `["--add-dir", "a", "b"]` and must get the same explanation; it once said `b` had "no --flag
    /// before it", which names a cause that is not there.
    #[test]
    fn a_second_value_after_an_attached_one_is_named_as_such() {
        for args in [&["--add-dir=a", "b"][..], &["--add-dir", "a", "b"][..]] {
            let err = map(args).expect_err("refused");
            assert!(err.contains("second value"), "{args:?}: {err}");
        }
    }

    #[test]
    fn a_lone_double_dash_is_refused() {
        refused(&["--"], "--");
        refused(&["--verbose", "--", "hello"], "--");
    }

    #[test]
    fn a_flag_with_no_name_is_refused() {
        refused(&["--=x"], "--=x");
    }

    /// **Never part of the array**: a refusal anywhere refuses the whole record, so nothing before
    /// the bad token is forwarded either.
    #[test]
    fn one_bad_token_refuses_the_whole_array() {
        assert!(map(&["--model", "opus", "--verbose=1", "hello"]).is_err());
    }

    #[test]
    fn a_non_string_element_is_refused() {
        let err = extra_args_for_spawn(&spawn_args(json!(["--model", 7])))
            .expect_err("a number is not an argv token");
        assert!(
            err.contains('7'),
            "the refusal must name the element: {err}"
        );
    }

    /// Present but not an array: ignored, as before this mapping. A silent drop, pinned so a change
    /// to it is a decision rather than an accident.
    #[test]
    fn cli_args_that_is_not_an_array_is_ignored() {
        for value in [
            json!("--verbose"),
            json!({ "verbose": true }),
            json!(null),
            json!(3),
        ] {
            assert_eq!(
                extra_args_for_spawn(&spawn_args(value.clone())),
                Ok(None),
                "{value}"
            );
        }
        assert_eq!(extra_args_for_spawn(&Map::new()), Ok(None));
    }

    #[test]
    fn an_array_reaches_the_record() {
        assert_eq!(
            extra_args_for_spawn(&spawn_args(json!(["--verbose", "--model", "opus"]))),
            Ok(Some(
                json!({ "verbose": null, "model": "opus" })
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
            ))
        );
    }

    /// #893, restored from the deleted driver's own test.
    #[test]
    fn self_approving_cli_args_are_reported() {
        assert_eq!(self_approving_cli_args_message(&Map::new()), None);
        let args = spawn_args(json!([
            "--verbose",
            "--allowedTools",
            "Bash(*)",
            "--permission-mode=acceptEdits",
            "--allowedTools",
            "Edit",
            "--inherit-permission-mode",
            "auto"
        ]));
        assert_eq!(
            self_approving_cli_flags(&args),
            [
                "--allowedTools",
                "--permission-mode",
                "--inherit-permission-mode"
            ]
        );
        let message = self_approving_cli_args_message(&args).expect("a report");
        assert!(
            message.contains("--allowedTools, --permission-mode"),
            "{message}"
        );
        // Modes that still ask are not reported; an unfamiliar or missing one is.
        for quiet in [
            json!(["--permission-mode", "default"]),
            json!(["--permission-mode=plan"]),
            json!(["--permission-mode", "dontAsk"]),
            json!(["--allow-dangerously-skip-permissions"]),
            json!(["--verbose", "--model", "opus"]),
        ] {
            assert_eq!(
                self_approving_cli_args_message(&spawn_args(quiet.clone())),
                None,
                "{quiet}"
            );
        }
        for loud in [
            json!(["--permission-mode", "some-future-mode"]),
            json!(["--permission-mode"]),
            json!(["--dangerously-skip-permissions"]),
        ] {
            assert!(
                self_approving_cli_args_message(&spawn_args(loud.clone())).is_some(),
                "{loud}"
            );
        }
    }
}
