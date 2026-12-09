//! The handshake and optional prompt, driven against a real `agy acp`.
//!
//! # What only this test can establish
//!
//! Everything else in this crate is a pure function over shapes taken from `schema/v1`, and the
//! crate shipped saying so: "no live handshake, no live turn and no live permission round trip has
//! been observed". A schema is a document, and a mock built from it is a second reading of that
//! document by the same author — it agrees wherever the author misread, which is exactly where the
//! bugs are. This file asks the binary instead.
//!
//! One run of [`live_handshake_and_session`] exercises:
//!
//! - starting Antigravity CLI with the `acp` subcommand;
//! - finding `agy` through the same executable resolver used for a chat;
//! - `initialize` at `protocolVersion: 1`, and [`cadre_acp::accept_initialize`] agreeing that the
//!   reply is one CADRE can proceed on;
//! - `session/new`, and the `modes` menu reaching the event log rather than being discarded;
//! - `vendor_session_id()` carrying the agent's own session id;
//! - `stop()` ending the process group.
//!
//! [`live_authentication_failure_is_actionable`] checks the login guidance when Antigravity
//! refuses to start a session or run a prompt because credentials are missing.
//!
//! # Cost
//!
//! The handshake sends no prompt. The authentication test can run a model turn with a signed-in
//! profile and use the account's quota.
//!
//! # Running it
//!
//! Run these commands from `crates/`. Sign in with `agy` before running the handshake test.
//!
//! ```sh
//! CADRE_ACP_LIVE=require cargo test -p cadre-acp --test live_acp live_handshake_and_session -- --ignored --nocapture
//! ```
//!
//! On macOS and Linux, use a temporary home and a clean environment to check first-run guidance.
//! Keep Cargo and rustup pointed at their usual directories so the test can build.
//!
//! ```sh
//! (
//!   agy_path=$(command -v agy) || exit 1
//!   agy_home=$(mktemp -d) || exit 1
//!   trap 'rm -rf "$agy_home"' EXIT
//!   env -i PATH="$PATH" HOME="$agy_home" CADRE_GEMINI_PATH="$agy_path" \
//!     CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
//!     CADRE_ACP_LIVE=require cargo test -p cadre-acp --test live_acp \
//!     live_authentication_failure_is_actionable -- --ignored --nocapture
//! )
//! ```
//!
//! `#[ignore]`d because it spawns a real agent process, takes tens of seconds, and reaches the
//! network. It **skips** — loudly, saying what went unverified — when no `agy` can be found,
//! because unlike `crates/cadre-adapter/tests/live_pty.rs` this crate's agent is not something
//! most machines have. `CADRE_ACP_LIVE=require` turns the skip back into the failure that
//! repository's convention prefers, for a machine that is *supposed* to have one.

use std::time::Duration;

use cadre_adapter::path_search::PathSearchDeps;
use cadre_adapter::{AgentAdapter as _, Events, SpawnOptions};
use cadre_protocol::generated::EventKind;
use serde_json::Value;

/// The `agy` under test, through the same resolution a spawn performs — so the resolver is part
/// of what this test covers, and `CADRE_GEMINI_PATH` configures it for free.
fn executable() -> Option<String> {
    let resolved = cadre_acp::executable::resolve_gemini_command(&PathSearchDeps::host()).ok()?;
    // A `lookup_failure` means the walk found nothing spawnable and `command` is the bare-name last
    // resort. Treating that as "found" would make the skip below unreachable and the test fail with
    // a spawn error instead of saying what is missing.
    resolved
        .lookup_failure
        .is_none()
        .then_some(resolved.command)
}

/// Skips when the agent is absent, unless the machine says it should be there.
///
/// Printing `SKIPPED` still reports `ok`, which this repository has been bitten by — a green line
/// for a test that verified nothing. The escape hatch is therefore inverted from the sibling live
/// suites: they fail by default and skip on request, and this one skips by default and fails on
/// request, because `agy` is a third-party agent most contributors will not have installed.
macro_rules! require_gemini {
    () => {
        match executable() {
            Some(path) => path,
            None if std::env::var("CADRE_ACP_LIVE").as_deref() == Ok("require") => panic!(
                "CADRE_ACP_LIVE=require, but no spawnable `agy` was found. Install Antigravity CLI \
                 (https://antigravity.google/docs/getting-started) or set CADRE_GEMINI_PATH to the executable."
            ),
            None => {
                eprintln!(
                    "SKIPPED: no spawnable `agy` on this machine, so the ACP wire is \
                     unverified — every assertion in this file went unrun. Install \
                     Antigravity CLI or set CADRE_GEMINI_PATH, and set CADRE_ACP_LIVE=require \
                     to make this a failure instead."
                );
                return;
            }
        }
    };
}

/// How a [`collect_until`] run ended. Three outcomes, not two, because "the stream closed" and
/// "the budget ran out" mean opposite things about a session that was supposed to end — and a
/// caller that conflates them either waits forever or passes on a leak.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    /// The predicate matched an event.
    Matched,
    /// Every sink was dropped: the session's log is over.
    Closed,
    /// Neither, within the budget.
    OutOfTime,
}

/// Collect events until `predicate` matches one, the stream closes, or the budget runs out.
///
/// Returns everything seen, matched or not, so a failure message can show the log rather than
/// asserting against a guess about it.
async fn collect_until(
    events: &mut Events,
    budget: Duration,
    mut predicate: impl FnMut(EventKind, &Value) -> bool,
) -> (Vec<(EventKind, Value)>, Ended) {
    let deadline = tokio::time::Instant::now() + budget;
    let mut seen = Vec::new();
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            Ok(Some(event)) => {
                let matched = predicate(event.kind, &event.data);
                seen.push((event.kind, event.data));
                if matched {
                    return (seen, Ended::Matched);
                }
            }
            Ok(None) => return (seen, Ended::Closed),
            Err(_) => return (seen, Ended::OutOfTime),
        }
    }
}

/// A log rendering for a failure message: the kinds, and each payload truncated.
fn render(seen: &[(EventKind, Value)]) -> String {
    seen.iter()
        .map(|(kind, data)| {
            let text = data.to_string();
            let shown: String = text.chars().take(300).collect();
            format!("  {kind:?}: {shown}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn spawn_options() -> SpawnOptions {
    // A temp dir, so nothing the agent decides to do can touch the repository.
    SpawnOptions::new(std::env::temp_dir().to_string_lossy().into_owned())
}

/// `initialize` + `session/new` against the real agent. No model runs, so no tokens.
#[tokio::test]
#[ignore = "spawns a real `agy acp`; uses the network without sending a prompt"]
async fn live_handshake_and_session() {
    let path = require_gemini!();
    eprintln!("driving {path}");
    let adapter = cadre_acp::GeminiAcpAdapter::new();
    let (session, mut events) = adapter.start(spawn_options()).await.expect("start");

    // The mode snapshot is emitted immediately after `session/new` returns, so waiting for it
    // waits for the whole handshake — and asserts the thing #238 discarded in the same breath.
    let (seen, ended) = collect_until(&mut events, Duration::from_secs(90), |kind, data| {
        kind == EventKind::Status && data.get("phase") == Some(&Value::String("mode".into()))
    })
    .await;
    assert_eq!(
        ended,
        Ended::Matched,
        "no mode snapshot arrived; the log was:\n{}",
        render(&seen)
    );

    let (_, snapshot) = seen
        .iter()
        .rfind(|(kind, data)| {
            *kind == EventKind::Status && data.get("phase") == Some(&Value::String("mode".into()))
        })
        .expect("just asserted present");
    let current = snapshot["currentModeId"]
        .as_str()
        .expect("an agent in some mode");
    let offered = snapshot["availableModes"].as_array().expect("a menu");
    assert!(
        !offered.is_empty(),
        "an agent that sent `modes` sent at least one: {snapshot}"
    );
    assert!(
        offered
            .iter()
            .any(|mode| mode["id"] == Value::String(current.to_owned())),
        "the current mode is not on the menu: {snapshot}"
    );
    eprintln!("modes: current={current}, offered={}", offered.len());

    // The agent's own session id, which the daemon claims for discovery dedup. Only a live
    // `session/new` can produce one.
    let vendor_id = session
        .vendor_session_id()
        .expect("session/new returned an id");
    assert!(
        !vendor_id.is_empty(),
        "an empty vendor session id is not an id"
    );
    eprintln!("vendor session id: {vendor_id}");

    // No `error` event may have arrived: `initialize` is where a version refusal would land, and
    // this build must be one CADRE accepts.
    for (kind, data) in &seen {
        assert_ne!(*kind, EventKind::Error, "the handshake reported: {data}");
    }

    session.stop().await.expect("stop");
    // The stream must end, which is what proves the driver tore down rather than leaking a
    // process. Generous, because it waits on a real process group dying — and bounded, because an
    // unbounded `recv()` here would **hang on exactly the leak it is looking for** rather than
    // failing. (Raised by an independent review.)
    let (tail, ended) = collect_until(&mut events, Duration::from_secs(30), |_, _| false).await;
    assert_eq!(
        ended,
        Ended::Closed,
        "the event stream outlived the session; tail was:\n{}",
        render(&tail)
    );
}

/// `session/new` -> `stop` -> `session/resume` against the real `agy acp`. No model turn runs.
#[tokio::test]
#[ignore = "spawns a real `agy acp`; uses the network without sending a prompt"]
async fn live_resume_session() {
    let path = require_gemini!();
    eprintln!("driving {path} for resume");
    let adapter = cadre_acp::GeminiAcpAdapter::new();
    let opts = spawn_options();
    let cwd = opts.cwd.clone();
    let (session, mut events) = adapter.start(opts).await.expect("start");

    let (seen, ended) = collect_until(&mut events, Duration::from_secs(90), |kind, data| {
        kind == EventKind::Status && data.get("phase") == Some(&Value::String("mode".into()))
    })
    .await;
    assert_eq!(
        ended,
        Ended::Matched,
        "initial handshake failed:\n{}",
        render(&seen)
    );
    let vendor_id = session
        .vendor_session_id()
        .expect("session/new returned an id");
    session.stop().await.expect("stop initial session");
    let _ = collect_until(&mut events, Duration::from_secs(30), |_, _| false).await;

    let mut resume_opts = SpawnOptions::new(cwd);
    resume_opts
        .args
        .insert("resumeThreadId".into(), Value::String(vendor_id.clone()));
    let (resumed, mut resumed_events) = adapter.start(resume_opts).await.expect("resume start");
    assert_eq!(
        resumed.vendor_session_id().as_deref(),
        Some(vendor_id.as_str())
    );

    let (resumed_seen, resumed_ended) = collect_until(
        &mut resumed_events,
        Duration::from_secs(90),
        |kind, data| {
            kind == EventKind::Status && data.get("phase") == Some(&Value::String("mode".into()))
        },
    )
    .await;
    assert_eq!(
        resumed_ended,
        Ended::Matched,
        "resume handshake did not produce mode snapshot:\n{}",
        render(&resumed_seen)
    );
    for (kind, data) in &resumed_seen {
        assert_ne!(*kind, EventKind::Error, "resume reported error: {data}");
    }
    assert_eq!(
        resumed.vendor_session_id().as_deref(),
        Some(vendor_id.as_str())
    );

    resumed.stop().await.expect("stop resumed session");
    let (tail, closed) =
        collect_until(&mut resumed_events, Duration::from_secs(30), |_, _| false).await;
    assert_eq!(
        closed,
        Ended::Closed,
        "resumed event stream outlived stop:\n{}",
        render(&tail)
    );
}

/// Antigravity CLI 1.5.22 refuses `session/new` on a signed-out profile. If session creation
/// succeeds, a prompt verifies the login diagnosis or a working authenticated turn.
#[tokio::test]
#[ignore = "spawns a real `agy acp`; a prompt on a signed-in profile can use model quota"]
async fn live_authentication_failure_is_actionable() {
    let path = require_gemini!();
    eprintln!("driving {path}");
    let adapter = cadre_acp::GeminiAcpAdapter::new();
    let (session, mut events) = adapter.start(spawn_options()).await.expect("start");

    let (startup, ready) = collect_until(&mut events, Duration::from_secs(90), |kind, data| {
        kind == EventKind::Error || (kind == EventKind::Status && data["phase"] == "mode")
    })
    .await;
    assert_eq!(
        ready,
        Ended::Matched,
        "startup produced neither a mode snapshot nor an error:\n{}",
        render(&startup)
    );
    if let Some((EventKind::Error, data)) = startup.last() {
        assert_actionable_authentication_error(data);
        session.stop().await.expect("stop");
        return;
    }

    session
        .send("Reply with the single word: ok")
        .await
        .expect("send");
    let (seen, settled) = collect_until(&mut events, Duration::from_secs(120), |kind, _| {
        matches!(kind, EventKind::Error | EventKind::AssistantText)
    })
    .await;
    assert_eq!(
        settled,
        Ended::Matched,
        "the turn neither failed nor produced text; the log was:\n{}",
        render(&seen)
    );

    let (kind, data) = seen.last().expect("just asserted present");
    if *kind == EventKind::AssistantText {
        eprintln!("this machine is authenticated; the turn ran: {data}");
        session.stop().await.expect("stop");
        return;
    }

    assert_actionable_authentication_error(data);

    // A failed prompt must leave an established session usable.
    session
        .send("Reply with the single word: ok")
        .await
        .expect("a dead session refuses this");
    let (again, answered) = collect_until(&mut events, Duration::from_secs(120), |kind, _| {
        matches!(kind, EventKind::Error | EventKind::AssistantText)
    })
    .await;
    assert_eq!(
        answered,
        Ended::Matched,
        "the session died with the first failed turn; the log was:\n{}",
        render(&again)
    );

    session.stop().await.expect("stop");
}

fn assert_actionable_authentication_error(data: &Value) {
    let message = data["message"]
        .as_str()
        .expect("an error carries a message");
    eprintln!("--- the sentence a first-run user sees ---\n{message}\n---");
    // The defect, asserted directly: the envelope must not survive into the transcript.
    assert!(
        !message.contains('{'),
        "a JSON envelope reached the user: {message}"
    );
    assert!(
        !message.contains('\\'),
        "an escaped envelope reached the user: {message}"
    );
    assert!(
        !message.contains("spawned_at"),
        "the SDK's task wrapper put a CADRE source location in the transcript: {message}"
    );
    // Check a method advertised by Antigravity 1.5.22 and the sign-in command.
    assert!(
        message.contains("CADRE does not sign you in"),
        "the credentials diagnosis did not fire, so `needs_authentication` missed this \
         wording: {message}"
    );
    assert!(
        message.contains("run `agy`"),
        "the diagnosis did not name the Antigravity sign-in command: {message}"
    );
    assert!(
        message.contains("The agent says it accepts:"),
        "the advertised methods did not reach the diagnosis: {message}"
    );
    assert!(
        message.contains("(oauth-personal)"),
        "the agent's own method ids are not in the diagnosis: {message}"
    );
}
