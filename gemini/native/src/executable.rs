//! Where `gemini` is found — **by delegation**, because D3 forbids a second answer to this.
//!
//! Gemini CLI is Node software distributed through npm, which is exactly the case the shared
//! resolver has to get right: `npm i -g @google/gemini-cli` puts a `gemini.cmd` on a Windows
//! `PATH` and no executable image. `cadre_adapter::path_search::resolve_vendor_command` already
//! knows which spawn methods can run one, already knows `CADRE_*_PATH` overrides the search, and
//! already prepares the diagnosis for the bare-spawn last resort. This module supplies four
//! strings and a [`cadre_adapter::path_search::SpawnVia`], and nothing else.
//!
//! **There is no Node-locating logic here and there must never be.** Zed's approach — system Node
//! via `which`, semver-gated, else download v24 into the data dir — is recorded in the design as
//! the reference implementation of a problem CADRE does not have. We never run a bridge, so we
//! never need a runtime: we spawn the command the user installed, and if npm's shim is the only
//! thing on `PATH` the resolver says so in a sentence naming both fixes.
//!
//! # Measured on Windows: the shim is the answer, not a gap
//!
//! `npm i -g @google/gemini-cli` on Windows installs **`gemini.cmd`, `gemini.ps1` and a `sh`
//! script — and no executable image**. An earlier edition of this module recorded that as a dead
//! end and concluded "Gemini CLI is therefore unrunnable on Windows as npm installs it". That was
//! wrong, and wrong in a way worth naming, because it gated the whole of Spec C on this platform:
//! it rested on `std::process::Command` being unable to run a `.cmd`, which measures false.
//! Windows starts a `.bat`/`.cmd` from `CreateProcess` by handing the command line to `cmd.exe`,
//! and Rust's `Command` has quoted for that hand-off since the CVE-2024-24576 fix. Measured
//! against `@google/gemini-cli` 0.55.1 on this machine:
//!
//! - `Command::new(r"C:\nvm4w\nodejs\gemini.cmd").arg("--version")` — exit 0, prints `0.55.1`;
//! - `Command::new(r"C:\nvm4w\nodejs\gemini")`, the extensionless sh script — `os error 193`,
//!   which is why `PATHEXT` never offering the empty extension is right rather than a limitation;
//! - `gemini.ps1` is never tried: `.PS1` is not in `PATHEXT`, and `powershell -File` is a shell
//!   invocation this repository does not make.
//!
//! ACP is stdio, so [`resolve_gemini_command`] asks for
//! [`cadre_adapter::path_search::SpawnVia::StdProcess`] and the `.cmd` resolves. The refusal that
//! remains belongs to `pty` mode rather than to any vendor: `portable_pty` quotes by the ordinary
//! `argv` rules, so a quote in an argument would reach `cmd.exe` as a command. `SpawnVia` carries
//! that measurement in full.
//!
//! `crates/cadre-acp/tests/live_acp.rs` now runs against the npm install itself — the
//! purpose-built launcher `.exe` an earlier run needed is gone, and with it the last part of this
//! crate's Windows story that was not the user's own install.

use cadre_adapter::path_search::{
    resolve_vendor_command, PathSearchDeps, ResolvedCommand, SpawnVia, VendorCommand,
};
use cadre_adapter::AdapterAvailability;

/// The override, spelled like `CADRE_CLAUDE_PATH` and `CADRE_CODEX_PATH` before it.
pub const GEMINI_PATH_ENV: &str = "CADRE_GEMINI_PATH";

/// The command, as the user installed it.
pub const GEMINI_COMMAND: &str = "agy";

/// The subcommand that puts Antigravity CLI into ACP mode (`agy acp`).
pub const ACP_FLAG: &str = "acp";

/// The three vendor-specific facts the shared chain needs.
pub const GEMINI: VendorCommand = VendorCommand {
    command: GEMINI_COMMAND,
    override_env: GEMINI_PATH_ENV,
    label: "Antigravity CLI",
    install_url: "https://antigravity.google/docs/getting-started",
};

/// Resolve the `gemini` executable.
///
/// # Errors
///
/// Only from the override branch — the only one that can be *wrong* rather than empty.
pub fn resolve_gemini_command(deps: &PathSearchDeps) -> Result<ResolvedCommand, String> {
    // ACP is JSON-RPC on stdio and the SDK spawns through `std::process::Command`
    // (`acp_agent.rs::spawn_process`), so the spawn method is a fact about this driver rather than
    // a choice a caller makes — and it is the method that can run npm's `.cmd` shim.
    resolve_vendor_command(GEMINI, deps, SpawnVia::StdProcess)
}

/// The process-wide `gemini` probe, so the registry can advertise "this machine can run gemini"
/// separately from "CADRE supports gemini".
///
/// A bare-spawn last resort is reported as **unavailable** with the prepared reason, exactly as
/// Codex's probe does: on a machine where the walk found nothing, a bare spawn is overwhelmingly
/// "no such program", and the alternative is advertising an install that is not there.
#[must_use]
pub fn gemini_availability() -> &'static cadre_adapter::AvailabilityProbe {
    static PROBE: std::sync::OnceLock<cadre_adapter::AvailabilityProbe> =
        std::sync::OnceLock::new();
    PROBE.get_or_init(|| {
        cadre_adapter::AvailabilityProbe::new(|| {
            let resolved = resolve_gemini_command(&PathSearchDeps::host())?;
            match resolved.lookup_failure {
                Some(reason) => Err(reason),
                None => Ok(resolved.command),
            }
        })
    })
}

/// This machine's answer, for [`cadre_adapter::AgentAdapter::probe`].
#[must_use]
pub fn probe() -> AdapterAvailability {
    gemini_availability().check()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cadre_adapter::path_search::Platform;
    use std::collections::{BTreeMap, HashSet};

    /// Deps over a fixed set of "files that exist", so a Windows walk is assertable from a Linux
    /// CI box. `cadre-adapter`'s own helper is crate-private, and the struct is public precisely
    /// so a consumer can build one.
    fn fake(platform: Platform, path_var: &str, files: &[&str]) -> PathSearchDeps {
        let owned: HashSet<String> = files
            .iter()
            .map(|f| {
                if platform == Platform::Windows {
                    f.to_lowercase()
                } else {
                    (*f).to_string()
                }
            })
            .collect();
        let mut env = BTreeMap::new();
        env.insert("PATH".to_string(), path_var.to_string());
        PathSearchDeps {
            platform,
            env,
            is_executable: Box::new(move |p| {
                let key = if platform == Platform::Windows {
                    p.to_lowercase()
                } else {
                    p.to_string()
                };
                owned.contains(&key)
            }),
            configured: BTreeMap::new(),
        }
    }

    #[test]
    fn an_installed_gemini_resolves_to_its_absolute_path() {
        let deps = fake(Platform::Posix, "/usr/local/bin", &["/usr/local/bin/agy"]);
        let resolved = resolve_gemini_command(&deps).unwrap();
        assert_eq!(resolved.command, "/usr/local/bin/agy");
        assert_eq!(resolved.lookup_failure, None);
    }

    /// **The shim case, and the reason this crate writes no resolver of its own.** ACP is stdio,
    /// the SDK spawns through `std::process::Command`, and that runs a `.cmd` with the escaping the
    /// CVE-2024-24576 fix added — so a `.cmd` shim is launchable rather than a diagnosis.
    #[test]
    fn an_npm_shim_is_what_an_acp_spawn_launches() {
        let deps = fake(Platform::Windows, r"C:\bin", &[r"C:\bin\agy.cmd"]);
        let resolved = resolve_gemini_command(&deps).unwrap();
        assert_eq!(resolved.command, r"C:\bin\agy.cmd");
        assert_eq!(
            resolved.lookup_failure, None,
            "a launchable shim is not a failure"
        );
    }

    /// A real `agy.exe` beside the shim still wins, so nothing above changes what a native
    /// install resolves to.
    #[test]
    fn an_executable_image_still_beats_the_shim_beside_it() {
        let deps = fake(
            Platform::Windows,
            r"C:\bin",
            &[r"C:\bin\agy.cmd", r"C:\bin\agy.exe"],
        );
        assert_eq!(
            resolve_gemini_command(&deps).unwrap().command,
            r"C:\bin\agy.exe"
        );
    }

    #[test]
    fn a_missing_gemini_prepares_a_not_found_diagnosis_naming_both_fixes() {
        let deps = fake(Platform::Posix, "/usr/bin", &[]);
        let resolved = resolve_gemini_command(&deps).unwrap();
        assert_eq!(resolved.command, "agy");
        let reason = resolved.lookup_failure.unwrap();
        assert!(reason.contains("was not found on PATH"), "{reason}");
        assert!(reason.contains("antigravity.google"), "{reason}");
        assert!(reason.contains(GEMINI_PATH_ENV), "{reason}");
    }

    /// The override is checked by the same rules the search enforces, so a bad value is fatal
    /// rather than quietly falling through to an `agy` that happens to be on `PATH`.
    #[test]
    fn a_bad_override_is_fatal_rather_than_falling_through() {
        let mut deps = fake(Platform::Posix, "/usr/bin", &["/usr/bin/agy"]);
        deps.env
            .insert(GEMINI_PATH_ENV.to_string(), "/nope/agy".to_string());
        let error = resolve_gemini_command(&deps).unwrap_err();
        assert!(error.contains("is not an executable file"), "{error}");
    }

    /// Pointing the override at a `.cmd` shim is a reasonable thing for a user to do —
    /// and for a stdio agent it works, so it is honoured rather than refused.
    #[test]
    fn an_override_pointing_at_the_npm_shim_is_honoured() {
        let mut deps = fake(Platform::Windows, r"C:\bin", &[r"C:\alt\agy.cmd"]);
        deps.env
            .insert(GEMINI_PATH_ENV.to_string(), r"C:\alt\agy.cmd".to_string());
        assert_eq!(
            resolve_gemini_command(&deps).unwrap().command,
            r"C:\alt\agy.cmd"
        );
    }

    #[test]
    fn an_override_wins_over_a_gemini_on_path() {
        let mut deps = fake(
            Platform::Posix,
            "/usr/bin",
            &["/usr/bin/agy", "/opt/agy/bin/agy"],
        );
        deps.env
            .insert(GEMINI_PATH_ENV.to_string(), "/opt/agy/bin/agy".to_string());
        assert_eq!(
            resolve_gemini_command(&deps).unwrap().command,
            "/opt/agy/bin/agy"
        );
    }
}
