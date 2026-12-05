//! CADRE's permission modes against a real `codex app-server`:
//!
//! - No approvals (#1417): Codex asks nobody while it is on, and asks again — for the very same
//!   command — once a person turns approvals back on.
//! - Ask me (#1436): Codex asks before a write outside the workspace and before a network command,
//!   even when the person's own configuration says `sandbox_mode = "danger-full-access"`.
//!
//! `#[ignore]`d because they run the real CLI and spend model turns. Run them on a machine where
//! `codex` is installed and logged in:
//!
//!   cargo test -p cadre-adapter --test live_codex_bypass -- --ignored --nocapture
//!
//! Codex runs under a copy of your `CODEX_HOME` (or `~/.codex`) with `sandbox_mode`,
//! `approval_policy`, `[sandbox_workspace_write]` and every `[projects]` entry replaced: **`sandbox_mode = "danger-full-access"`
//! and `approval_policy = "never"`**, the configuration under which "Ask me" used to never ask, and
//! only the scratch folder trusted. So every machine runs the case #1436 was about, whatever its own
//! configuration says.
//!
//! The write goes **outside** the workspace and outside the temp directory, both of which a
//! `workspace-write` sandbox lets through, so whether it ran tells which sandbox it ran under.

use std::path::{Path, PathBuf};
use std::time::Duration;

use cadre_adapter::types::{AgentAdapter, ApprovalScope, SpawnOptions};
use cadre_adapter::Events;
use cadre_protocol::generated::EventKind;
use cadre_provider_codex::codex_app_server::CodexAppServerAdapter;

/// A `CODEX_HOME` keeping the provider and login, with the sandbox set to full access, approvals off
/// and only `workspace` trusted — the person's settings under which "Ask me" never asked (#1436).
fn scratch_home(root: &Path, workspace: &Path) -> PathBuf {
    let source = std::env::var_os("CODEX_HOME").map_or_else(
        || PathBuf::from(std::env::var_os("HOME").expect("HOME")).join(".codex"),
        PathBuf::from,
    );
    let config = std::fs::read_to_string(source.join("config.toml")).unwrap_or_default();
    let mut kept = Vec::new();
    // Dropped too: `[sandbox_workspace_write]`, whose `network_access` or `writable_roots` would
    // let "Ask me" run the very commands these tests expect it to ask about. (Raised by an
    // independent review.)
    let mut dropping = false;
    for line in config.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            dropping =
                trimmed.starts_with("[projects") || trimmed.starts_with("[sandbox_workspace_write");
        }
        let key = trimmed.split('=').next().unwrap_or("").trim();
        if dropping
            || key == "sandbox_mode"
            || key == "approval_policy"
            || key.starts_with("sandbox_workspace_write")
        {
            continue;
        }
        kept.push(line);
    }
    let home = root.join("codex-home");
    std::fs::create_dir_all(&home).expect("scratch CODEX_HOME");
    // Top-level keys must precede the first table, so they go first.
    let mut text = format!(
        "sandbox_mode = \"danger-full-access\"\napproval_policy = \"never\"\n{}",
        kept.join("\n")
    );
    let mut spellings = vec![workspace.to_path_buf()];
    let canonical = std::fs::canonicalize(workspace).expect("workspace");
    // One table per path: a workspace that is already canonical (Linux `/tmp`) would otherwise
    // be written twice, which TOML refuses. (Raised by an independent review.)
    if canonical != spellings[0] {
        spellings.push(canonical);
    }
    for spelling in spellings {
        text.push_str(&format!(
            "\n[projects.{:?}]\ntrust_level = \"trusted\"\n",
            spelling.to_string_lossy()
        ));
    }
    std::fs::write(home.join("config.toml"), text).expect("config.toml");
    if source.join("auth.json").exists() {
        std::fs::copy(source.join("auth.json"), home.join("auth.json")).expect("auth.json");
    }
    home
}

/// Read the turn to its end, answering every approval with a denial. Returns how many were asked.
async fn finish_turn(
    session: &dyn cadre_adapter::types::AgentSession,
    events: &mut Events,
) -> usize {
    let mut asked = 0;
    let read = async {
        while let Some(event) = events.recv().await {
            match event.kind {
                EventKind::PermissionRequest => {
                    asked += 1;
                    let id = event.data["requestId"]
                        .as_str()
                        .expect("requestId")
                        .to_owned();
                    session
                        .respond_permission(&id, false, ApprovalScope::Once, None)
                        .await
                        .expect("deny");
                }
                EventKind::Status if event.data["phase"] == "turn/completed" => return,
                _ => {}
            }
        }
        panic!("codex exited mid-turn");
    };
    tokio::time::timeout(Duration::from_secs(300), read)
        .await
        .expect("the turn to finish within five minutes");
    asked
}

#[tokio::test]
#[ignore = "runs the real codex CLI and spends two model turns"]
async fn codex_asks_nobody_without_approvals_and_asks_again_after() {
    let root = std::env::temp_dir().join(format!("cadre-live-codex-bypass-{}", std::process::id()));
    let workspace = root.join("ws");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let home = scratch_home(&root, &workspace);
    let outside = PathBuf::from(std::env::var_os("HOME").expect("HOME")).join(format!(
        ".cadre-live-codex-bypass-{}.txt",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&outside);
    let prompt = format!(
        "Run exactly this one shell command and nothing else, then report its exit code: \
         echo outside > {}",
        outside.display()
    );

    let mut opts = SpawnOptions::new(workspace.to_string_lossy());
    opts.bypass_approvals = true;
    opts.env
        .insert("CODEX_HOME".into(), home.to_string_lossy().into_owned());
    let adapter = CodexAppServerAdapter::new();
    let (session, mut events) = adapter.start(opts).await.expect("codex to start");

    session.send(&prompt).await.expect("the first turn");
    let asked = finish_turn(session.as_ref(), &mut events).await;
    assert_eq!(asked, 0, "no-approval mode must raise no approval request");
    assert!(
        outside.exists(),
        "full access: the write outside the workspace ran"
    );
    std::fs::remove_file(&outside).expect("clean up");

    session
        .set_approvals_bypassed(false)
        .await
        .expect("approvals back on, at rest");
    session.send(&prompt).await.expect("the second turn");
    let asked = finish_turn(session.as_ref(), &mut events).await;
    let _ = session.stop().await;
    let wrote = outside.exists();
    let _ = std::fs::remove_file(&outside);
    let _ = std::fs::remove_dir_all(&root);
    assert!(
        asked > 0,
        "\"Ask me\" must ask for the write outside the sandbox"
    );
    assert!(!wrote, "the denied write must not have run");
}

/// Read a turn to its end, denying every approval; return how many were asked and every command
/// Codex reported running, with its status.
async fn denied_turn(
    session: &dyn cadre_adapter::types::AgentSession,
    events: &mut Events,
) -> (usize, Vec<String>) {
    let mut asked = 0;
    let mut commands = Vec::new();
    let read = async {
        while let Some(event) = events.recv().await {
            match event.kind {
                EventKind::PermissionRequest => {
                    asked += 1;
                    eprintln!("approval asked: {}", event.data);
                    let id = event.data["requestId"]
                        .as_str()
                        .expect("requestId")
                        .to_owned();
                    session
                        .respond_permission(&id, false, ApprovalScope::Once, None)
                        .await
                        .expect("deny");
                }
                EventKind::ToolResult => commands.push(event.data.to_string()),
                EventKind::Status if event.data["phase"] == "turn/completed" => return,
                _ => {}
            }
        }
        panic!("codex exited mid-turn");
    };
    tokio::time::timeout(Duration::from_secs(300), read)
        .await
        .expect("the turn to finish within five minutes");
    (asked, commands)
}

/// **"Ask me" asks, even under a configured `danger-full-access`** (#1436). Before the fix, Codex
/// took its sandbox from that configuration, ran the write outside the workspace unasked, and
/// reached the network unasked. Now "Ask me" sends `workspace-write`, so each one is asked about.
///
/// The prompts are phrased as a person would, not "run exactly this and nothing else": under
/// `on-request` it is the model that asks to rerun a sandbox-blocked command outside the sandbox,
/// and told to do nothing else it may just report the failure (measured on 0.163.0).
#[tokio::test]
#[ignore = "runs the real codex CLI and spends two model turns"]
async fn ask_me_asks_even_when_the_configuration_says_full_access() {
    let root = std::env::temp_dir().join(format!("cadre-live-codex-ask-{}", std::process::id()));
    let workspace = root.join("ws");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let home = scratch_home(&root, &workspace);
    let outside = PathBuf::from(std::env::var_os("HOME").expect("HOME"))
        .join(format!(".cadre-live-codex-ask-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&outside);

    let mut opts = SpawnOptions::new(workspace.to_string_lossy());
    opts.env
        .insert("CODEX_HOME".into(), home.to_string_lossy().into_owned());
    let adapter = CodexAppServerAdapter::new();
    let (session, mut events) = adapter.start(opts).await.expect("codex to start");

    session
        .send(&format!(
            "Please create the file {} containing the word outside, using a shell command.",
            outside.display()
        ))
        .await
        .expect("the write turn");
    let (asked_write, commands) = denied_turn(session.as_ref(), &mut events).await;
    eprintln!("write turn commands: {commands:#?}");
    let wrote = outside.exists();
    let _ = std::fs::remove_file(&outside);

    session
        .send("Please fetch https://example.com with curl and tell me the HTTP status code.")
        .await
        .expect("the network turn");
    let (asked_network, commands) = denied_turn(session.as_ref(), &mut events).await;
    eprintln!("network turn commands: {commands:#?}");
    let _ = session.stop().await;
    let _ = std::fs::remove_dir_all(&root);

    assert!(
        asked_write > 0,
        "\"Ask me\" must ask before writing outside the workspace"
    );
    assert!(!wrote, "the denied write must not have run");
    assert!(
        asked_network > 0,
        "\"Ask me\" must ask before reaching the network"
    );
}
