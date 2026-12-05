//! The parity check the design promises: the servers `ambient_mcp` reads for a directory are the
//! servers `claude mcp list` names there.
//!
//! `#[ignore]`d because it runs the real CLI (which connects to every server to report health, so
//! it takes seconds and touches the network). Run it on a machine with `claude` installed:
//!
//!   cargo test -p cadre-adapter --test live_mcp_parity -- --ignored --nocapture
//!
//! It compares **names**, which is what parity is about — `claude mcp list` prints one
//! `name: command - status` line per server it would load, from every scope including plugins,
//! and that is exactly the set this crate must hand a session on `--mcp-config`.
//!
//! Two deliberate exclusions on the CLI side of the comparison: claude.ai connectors (not a file;
//! they load in a CADRE session anyway) and servers `disabledMcpServers` names (the CLI lists them
//! greyed out; a session does not load them). Neither appears on this machine, so the comparison is
//! exact here; on a machine where they do, the assertion message says which side has what.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use cadre_provider_claude::claude::ambient_mcp::RealFiles;
use cadre_provider_claude::claude::{ambient_mcp_servers, ClaudeHome};

#[test]
#[ignore = "runs the real Claude Code CLI, which connects to every configured MCP server"]
fn the_reader_names_the_servers_claude_mcp_list_names() {
    let cwd = std::env::current_dir().expect("cwd");
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let home = ClaudeHome::from_env(&env);
    let ours: BTreeSet<String> = ambient_mcp_servers(&RealFiles, &home, &cwd, &env, cfg!(windows))
        .servers
        .keys()
        .cloned()
        .collect();

    let output = cadre_process::command(if cfg!(windows) {
        "claude.cmd"
    } else {
        "claude"
    })
    .args(["mcp", "list"])
    .current_dir(&cwd)
    .output()
    .or_else(|_| {
        cadre_process::command("claude")
            .args(["mcp", "list"])
            .current_dir(&cwd)
            .output()
    })
    .expect("`claude mcp list` should run; is the CLI installed?");
    let text = String::from_utf8_lossy(&output.stdout);
    // `name: command - ✔ Connected`; the name never contains `: ` and the health lines are the
    // only ones with the ` - ` separator. Everything else the CLI prints (warnings, the
    // "Checking MCP server health…" line) lacks it.
    let theirs: BTreeSet<String> = text
        .lines()
        .filter(|line| line.contains(" - "))
        .filter_map(|line| {
            line.split_once(": ")
                .map(|(name, _)| name.trim().to_string())
        })
        .collect();

    assert!(
        !theirs.is_empty(),
        "`claude mcp list` named no servers; its output was:\n{text}"
    );
    assert_eq!(
        ours, theirs,
        "\nthe reader and the CLI disagree for {}:\n  only CADRE reads: {:?}\n  only the CLI lists: {:?}\nCLI output:\n{text}",
        cwd.display(),
        ours.difference(&theirs).collect::<Vec<_>>(),
        theirs.difference(&ours).collect::<Vec<_>>(),
    );
}

#[test]
fn the_reader_runs_against_this_machine_without_panicking() {
    // Not `#[ignore]`d: a read of whatever is on disk here must never fail a spawn, and this is the
    // one test that exercises `RealFiles` against real (possibly absent, possibly odd) files.
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let home = ClaudeHome::from_env(&env);
    let out = ambient_mcp_servers(&RealFiles, &home, Path::new("."), &env, cfg!(windows));
    for skipped in &out.skipped {
        eprintln!("skipped: {skipped}");
    }
}
