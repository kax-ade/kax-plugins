//! Where the Node host script and its Node are found.
//!
//! # Two lookups, and they are deliberately different in kind
//!
//! **The script** ships with CADRE, so this module looks for it the way `cadred`'s
//! `plugins/packages.rs` looks for `plugins/`: an explicit `CADRE_CLAUDE_HOST` wins, then the
//! resources beside the running executable, then the checkout. A daemon started from a terminal
//! and one started by the desktop app have different working directories and different neighbours,
//! and both must find the same file.
//!
//! **The checkout and the cwd are taken only when they are a CADRE source tree** — a directory
//! with `pnpm-workspace.yaml` and `crates/cadre-adapter/Cargo.toml` ([`is_cadre_checkout`]), the
//! same idea as the `frame-runtime/` marker `plugins/packages.rs` requires. Both candidates are
//! derived, not chosen: three levels above an installed executable is `/Applications` or
//! `C:\Users`, and the cwd is whatever directory the daemon was started in. Without the marker, any
//! `packages/claude-host/src/host.mjs` that happened to sit there would be run by Node with the
//! daemon's privileges. The marker is a test for "this is the source tree", not an authentication:
//! someone who can write both marker files and the script into one of those directories can still
//! have it run.
//!
//! The two candidates beside the executable (`../Resources` and its own directory) are not gated:
//! they are where an installed bundle puts the script.
//!
//! **Node** does not ship — that is the owner's decision, and `cadred::node_runtime` is the store
//! that resolves, probes and can download one. This module provides only the *fallback* used when
//! no store is attached (a unit test, a registry built without a daemon), which is a `PATH` walk
//! with the `CADRE_PLUGIN_NODE` override honoured. The daemon injects the real resolver; see
//! `cadred::adapters::create_adapter_registry_with`.

use std::path::{Path, PathBuf};

use cadre_adapter::path_search::{find_executable_on_path, PathSearchDeps, SpawnVia};

/// An explicit answer, and it is not second-guessed. The desktop app sets this to the host it
/// installed, the way it sets `CADRE_PLUGIN_ROOT` for the plugin bundles.
pub const HOST_ENV: &str = "CADRE_CLAUDE_HOST";

/// The Node override the plugin supervisor already honours, reused so a developer configures Node
/// once for the whole repository rather than once per subsystem.
pub const NODE_ENV: &str = "CADRE_PLUGIN_NODE";

/// The script's own name. An explicit answer may name the **host's own directory** — which is what
/// the desktop shell passes, `<resources>/claude-host` — and neither of the two root-relative paths
/// below resolves from there. Without this the shell's hand-down produced
/// `<resources>/claude-host/claude-host/host.mjs`, a file that does not exist, and an installed app
/// fell through to its executable-relative candidates instead of the path it was handed. Found by
/// an independent review of the change that introduced it.
const SCRIPT_NAME: &str = "host.mjs";

/// The script's path relative to a **source tree** root.
const RELATIVE: &str = "packages/claude-host/src/host.mjs";

/// The script's path relative to a **bundled resources** root.
///
/// Two relative paths, not one, because the two layouts are genuinely different and a single
/// constant cannot serve both. `packages/client/scripts/bundle-claude-host.mjs` writes the esbuild
/// bundle to `<resources>/claude-host/host.mjs` — it does not preserve the checkout's shape, and it
/// must not: the bundle is one self-contained file, not a package tree.
///
/// **This was a real defect, caught by an independent review.** The first cut used the source-tree
/// path for every candidate, so `discover` could not find the layout CADRE's own bundler writes and
/// tests asserted a shape no bundler produced. The test passed because it wrote the file at the
/// path the code looked for; the real bundle would have been missed, and the failure would have
/// surfaced as "the host script was not found" on an installed app.
const BUNDLED_RELATIVE: &str = "claude-host/host.mjs";

/// Where the host script is, or `None` when it cannot be found.
///
/// `None` rather than a guessed path: a driver pointed at a file that does not exist would spawn a
/// Node that exits immediately, and the refusal the reader sees would be about the *session* rather
/// than about the missing asset.
#[must_use]
pub fn discover(explicit: Option<&Path>, exe: &Path, cwd: &Path) -> Option<PathBuf> {
    if let Some(root) = explicit {
        // An explicit answer may name the script, the host's own directory, or a repository root —
        // all three are natural things to set, and asking a person to know which is a needless
        // trap. The **bare name first**: the directory form is what the desktop shell passes
        // (`<resources>/claude-host`), and it is the one the two root-relative paths do not resolve
        // from. Getting this wrong sent an installed app looking for
        // `<resources>/claude-host/claude-host/host.mjs`.
        if root.is_file() {
            return Some(root.to_path_buf());
        }
        for relative in [SCRIPT_NAME, BUNDLED_RELATIVE, RELATIVE] {
            let candidate = root.join(relative);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let mut roots: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(bin) = exe.parent() {
        // An installed bundle, both layouts. These are the *bundled* relative path: the Tauri
        // resource directory holds `claude-host/host.mjs`, not a package tree.
        roots.push((bin.join("../Resources"), BUNDLED_RELATIVE));
        roots.push((bin.to_path_buf(), BUNDLED_RELATIVE));
        // Native provider plugin package layouts:
        // - `<pkg>/bin/cadre-provider-claude` with `<pkg>/claude-host/host.mjs` (only when the
        //   executable lives in a `bin/` directory beside `manifest.json`)
        // - `<resources>/plugin-bundles/<pkg>/bin/cadre-provider-claude` with
        //   `<resources>/claude-host/host.mjs` (only when nested under `plugin-bundles/`)
        if bin.file_name().and_then(|s| s.to_str()) == Some("bin") {
            if let Some(pkg) = bin.parent() {
                if pkg.join("manifest.json").is_file() {
                    roots.push((pkg.to_path_buf(), BUNDLED_RELATIVE));
                }
                if let Some(bundles_dir) = pkg.parent() {
                    if bundles_dir.file_name().and_then(|s| s.to_str()) == Some("plugin-bundles") {
                        if let Some(resources) = bundles_dir.parent() {
                            roots.push((resources.to_path_buf(), BUNDLED_RELATIVE));
                        }
                    }
                }
            }
        }
        // `crates/target/<profile>/cadre-provider-claude` → the checkout root, when it is one.
        if let Some(up) = bin.parent().and_then(Path::parent).and_then(Path::parent) {
            if is_cadre_checkout(up) {
                roots.push((up.to_path_buf(), RELATIVE));
            }
        }
    }
    if is_cadre_checkout(cwd) {
        roots.push((cwd.to_path_buf(), RELATIVE));
    }
    for (root, relative) in roots {
        let candidate = root.join(relative);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Whether `root` is a CADRE source checkout: `pnpm-workspace.yaml` and
/// `crates/cadre-adapter/Cargo.toml` are both files under it.
///
/// Gates the two *derived* roots in [`discover`]; see the module header for why, and for what it
/// does not protect against.
#[must_use]
pub fn is_cadre_checkout(root: &Path) -> bool {
    root.join("pnpm-workspace.yaml").is_file()
        && root
            .join("crates")
            .join("cadre-adapter")
            .join("Cargo.toml")
            .is_file()
}

/// [`discover`] against this process's own environment — the shape a caller wants.
#[must_use]
pub fn discover_host() -> Option<PathBuf> {
    let explicit = std::env::var_os(HOST_ENV).map(PathBuf::from);
    discover(
        explicit.as_deref(),
        &std::env::current_exe().unwrap_or_default(),
        &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    )
}

/// The fallback Node resolver: `CADRE_PLUGIN_NODE`, else a `PATH` walk.
///
/// **A refusal names what to do**, because "no Node" is a new requirement of this driver and the
/// person meeting it is looking at a Claude session that will not start. The daemon replaces this
/// with `node_runtime`'s resolver, which also knows about a configured or downloaded Node — this
/// one exists so a registry can be built without a daemon at all.
#[must_use]
pub fn fallback_node_resolver() -> super::NodeResolver {
    std::sync::Arc::new(|| {
        if let Some(over) = std::env::var_os(NODE_ENV) {
            let path = PathBuf::from(over);
            if path.is_file() {
                return Ok(path);
            }
            return Err(format!(
                "{NODE_ENV} names {}, which is not a file",
                path.display()
            ));
        }
        find_executable_on_path("node", &PathSearchDeps::host(), SpawnVia::StdProcess)
            .map(PathBuf::from)
            .ok_or_else(|| {
                "no Node.js was found on PATH. The Claude host needs one; install Node 22 or \
                 newer, or point CADRE at one in Settings."
                    .to_string()
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path) {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        std::fs::write(path, "").expect("write");
    }

    fn mark_checkout(root: &Path) {
        write(&root.join("pnpm-workspace.yaml"));
        write(&root.join("crates/cadre-adapter/Cargo.toml"));
    }

    /// **The security direction.** A stray `host.mjs` under the directory three levels above an
    /// installed executable (`/Applications`, `C:\\Users`), or in the daemon's cwd, is not run when
    /// nothing marks that directory as the source tree.
    #[test]
    fn an_unmarked_checkout_or_cwd_is_not_searched() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let apps = tmp.path().join("Applications");
        let exe = apps.join("CADRE.app/Contents/MacOS/cadre");
        write(&exe);
        write(&apps.join(RELATIVE));
        let cwd = tmp.path().join("home");
        write(&cwd.join(RELATIVE));

        assert_eq!(discover(None, &exe, &cwd), None);
    }

    /// The other direction: a marked checkout is found, both above the build output and as the cwd.
    #[test]
    fn a_marked_checkout_is_found_from_the_build_output_and_the_cwd() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let checkout = tmp.path().join("checkout");
        mark_checkout(&checkout);
        write(&checkout.join(RELATIVE));
        let exe = checkout.join("crates/target/debug/cadre");
        write(&exe);
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("mkdir");

        assert_eq!(
            discover(None, &exe, &elsewhere),
            Some(checkout.join(RELATIVE))
        );

        let far_exe = tmp.path().join("other/bin/cadre");
        write(&far_exe);
        assert_eq!(
            discover(None, &far_exe, &checkout),
            Some(checkout.join(RELATIVE))
        );
    }

    /// Half a marker is no marker.
    #[test]
    fn one_marker_file_alone_is_not_a_checkout() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        write(&root.join("pnpm-workspace.yaml"));
        assert!(!is_cadre_checkout(root));
        write(&root.join("crates/cadre-adapter/Cargo.toml"));
        assert!(is_cadre_checkout(root));
    }

    /// The bundle locations beside the executable are not gated: an installed app has no
    /// `pnpm-workspace.yaml`, and the script it ships must still be found.
    ///
    /// **The path written here is the one the bundler writes**, which the first version of this test
    /// got wrong: it wrote `packages/claude-host/src/host.mjs` under `Resources`, the shape a
    /// checkout has, and `discover` looked for the same wrong thing, so both agreed and neither
    /// matched `bundle-claude-host.mjs`. A test that writes the file where the code looks proves
    /// nothing about the layout the code must actually find. (Raised by an independent review.)
    #[test]
    fn a_bundled_script_beside_the_executable_is_found_without_a_marker() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let exe = tmp.path().join("CADRE.app/Contents/MacOS/cadre");
        write(&exe);
        let bundled = tmp
            .path()
            .join("CADRE.app/Contents/MacOS/../Resources")
            .join(BUNDLED_RELATIVE);
        write(&bundled);
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("mkdir");
        assert_eq!(discover(None, &exe, &elsewhere), Some(bundled));
    }

    /// **The source-tree shape is NOT found under `Resources`.**
    ///
    /// The falsifying half of the case above, and the one that would have caught the defect: a
    /// bundled resources directory holds one file, and a stray checkout-shaped tree beside an
    /// installed app must not be run — that is third-party-writable space.
    #[test]
    fn a_checkout_shaped_tree_under_resources_is_not_run() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let exe = tmp.path().join("CADRE.app/Contents/MacOS/cadre");
        write(&exe);
        // The layout the first cut looked for, and the one a bundled app never has.
        write(
            &tmp.path()
                .join("CADRE.app/Contents/MacOS/../Resources")
                .join(RELATIVE),
        );
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("mkdir");
        assert_eq!(discover(None, &exe, &elsewhere), None);
    }

    /// An explicit answer is taken as given, marker or not.
    #[test]
    fn an_explicit_script_is_not_second_guessed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let script = tmp.path().join("host.mjs");
        write(&script);
        let exe = tmp.path().join("bin/cadre");
        assert_eq!(discover(Some(&script), &exe, tmp.path()), Some(script));
    }

    /// **An explicit `CADRE_CLAUDE_HOST` naming the host's own directory.**
    ///
    /// This is the form the desktop shell actually passes — `<resources>/claude-host` — and the one
    /// the first version of this function could not resolve, because it tried only root-relative
    /// paths and so looked for `<dir>/claude-host/host.mjs` inside a directory already named
    /// `claude-host`. An installed app would then have ignored the path it was handed.
    ///
    /// The case exists because the defect had **no test**: the only explicit-path case used a *file*,
    /// so both the code and its coverage agreed on a shape the shell never sends. (Raised by an
    /// independent review of the change that introduced the bug.)
    #[test]
    fn an_explicit_host_directory_resolves_to_its_own_script() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("claude-host");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let script = dir.join("host.mjs");
        write(&script);
        let exe = tmp.path().join("bin/cadre");
        assert_eq!(discover(Some(&dir), &exe, tmp.path()), Some(script));
    }

    /// The source tree's own shape still resolves from an explicit repository root.
    #[test]
    fn an_explicit_checkout_root_resolves_to_the_package_source() {
        let tmp = tempfile::tempdir().expect("tempdir");
        write(&tmp.path().join("pnpm-workspace.yaml"));
        write(&tmp.path().join("crates/cadre-adapter/Cargo.toml"));
        let script = tmp.path().join(RELATIVE);
        write(&script);
        let exe = tmp.path().join("bin/cadre");
        assert_eq!(discover(Some(tmp.path()), &exe, tmp.path()), Some(script));
    }
}
