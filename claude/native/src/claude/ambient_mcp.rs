//! The MCP servers `claude` would load on its own in a working directory — read from the CLI's own
//! files, merged by the CLI's own rules, so a CADRE session can carry them on `--mcp-config`.
//!
//! # Why this exists
//!
//! The SDK adapter passes `--setting-sources=` (empty) so that a `~/.claude/settings.json` cannot
//! ungate every tool; measured against `claude` 2.1.251, that same flag also excludes user-scope
//! `~/.claude.json` servers *and* a project `.mcp.json`. The one switch gates two unrelated things.
//! Rather than widen it, CADRE reads what the CLI would have read and hands it over explicitly.
//! `docs/superpowers/specs/2026-09-03-mcp-parity-design.md` is the design; every rule below was
//! measured on this machine's real files, and the fixtures in the tests are copies of them.
//!
//! # The stack, highest precedence first
//!
//! 1. **local** — `~/.claude.json` → `projects[<cwd>].mcpServers`. The CLI writes the same
//!    directory under *both* slash spellings as separate keys, so the lookup normalises them.
//! 2. **project** — `<cwd>/.mcp.json`, gated by the approval fields, which the approval prompt
//!    writes into `projects[<cwd>]` of `~/.claude.json` and the docs place in
//!    `<cwd>/.claude/settings*.json`; both are read, disabled wins.
//! 3. **user** — `~/.claude.json` → `mcpServers`, minus `disabledMcpServers`.
//! 4. **plugins** — `plugins/installed_plugins.json` → `<installPath>/.mcp.json`, for plugins
//!    `enabledPlugins` turns on, named `plugin:<plugin>:<server>`.
//!
//! Whole entry wins; fields are never merged across scopes. `${VAR}` / `${VAR:-default}` are
//! expanded from the environment handed in, which is the child's. Anything unreadable is skipped
//! with a reason rather than failing the spawn — the roster then shows what did load.
//!
//! Pure over an injected [`FileReader`], so the rules are table-tested and the only I/O is the
//! `std::fs` implementation at the bottom.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// The files this module reads, abstracted so tests need no filesystem.
pub trait FileReader {
    /// The file's contents, or `None` for absent/unreadable — the two are the same to a reader
    /// that will skip the file either way.
    fn read(&self, path: &Path) -> Option<String>;
}

/// `std::fs`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealFiles;

impl FileReader for RealFiles {
    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

/// Where the CLI keeps its state, resolved the way the CLI does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeHome {
    /// `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
    pub config_dir: PathBuf,
    /// `~/.claude.json` by default — *beside* `~/.claude`, not inside it. With `CLAUDE_CONFIG_DIR`
    /// set it moves into that directory as `<dir>/.claude.json` — the CLI's rule for every file it
    /// owns, and the one `tests/live_pty.rs::claude_projects_root` already follows for `projects/`.
    pub json: PathBuf,
}

impl ClaudeHome {
    /// From the environment the child will inherit.
    #[must_use]
    pub fn from_env(env: &BTreeMap<String, String>) -> Self {
        let home = home_dir(env);
        match env.get("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
            Some(dir) => {
                let dir = PathBuf::from(dir);
                let json = dir.join(".claude.json");
                Self {
                    config_dir: dir,
                    json,
                }
            }
            None => Self {
                config_dir: home.join(".claude"),
                json: home.join(".claude.json"),
            },
        }
    }
}

/// The result: the merged map (name → server config, ready for `--mcp-config`) and what was skipped.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AmbientMcp {
    pub servers: Map<String, Value>,
    /// One line per file or entry that was not loaded, for a person. Empty on a clean read.
    pub skipped: Vec<String>,
}

/// Read and merge the CLI's MCP configuration for `cwd`.
///
/// `case_insensitive_paths` is `cfg!(windows)` in production: the `projects` keys are compared
/// after slash normalisation, and on Windows without regard to case.
#[must_use]
pub fn ambient_mcp_servers(
    files: &dyn FileReader,
    home: &ClaudeHome,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    case_insensitive_paths: bool,
) -> AmbientMcp {
    let mut out = AmbientMcp::default();
    let mut layers: Vec<(&'static str, Map<String, Value>)> = Vec::new();

    let claude_json = read_object(files, &home.json, &mut out.skipped);
    // Every `projects` entry that names this directory, the CLI's own spelling first. The CLI
    // writes the same directory under both slash spellings as *separate* keys, and on this machine
    // one spelling held the approvals while the other held empty lists — so reading one of them
    // would either lose the local servers or lose the approvals depending on which came first.
    // (Raised by an independent review.) Servers merge first-wins across the spellings, approvals
    // union.
    let project_entries: Vec<Map<String, Value>> = claude_json
        .as_ref()
        .and_then(|j| j.get("projects"))
        .and_then(Value::as_object)
        .map(|projects| project_entries_for(projects, cwd, case_insensitive_paths))
        .unwrap_or_default();

    // 1. local
    let mut local = Map::new();
    for entry in &project_entries {
        if let Some(servers) = entry.get("mcpServers").and_then(Value::as_object) {
            for (name, config) in server_entries(servers, &home.json, &mut out.skipped) {
                local.entry(name).or_insert(config);
            }
        }
    }
    if !local.is_empty() {
        layers.push(("local", local));
    }

    // 2. project, gated by approvals from both places the CLI keeps them.
    let project_settings = [
        cwd.join(".claude").join("settings.json"),
        cwd.join(".claude").join("settings.local.json"),
    ];
    let mut approvals = Approvals::default();
    for entry in &project_entries {
        approvals.absorb(entry);
    }
    let mut settings_docs: Vec<Map<String, Value>> = Vec::new();
    for path in &project_settings {
        if let Some(doc) = read_object(files, path, &mut out.skipped) {
            approvals.absorb(&doc);
            settings_docs.push(doc);
        }
    }
    let mcp_json = cwd.join(".mcp.json");
    if let Some(doc) = read_object(files, &mcp_json, &mut out.skipped) {
        if let Some(declared) = doc.get("mcpServers").and_then(Value::as_object) {
            let mut approved = Map::new();
            for (name, config) in server_entries(declared, &mcp_json, &mut out.skipped) {
                if approvals.allows(&name) {
                    approved.insert(name, config);
                } else {
                    out.skipped.push(format!(
                        "{}: `{name}` is not approved for this project",
                        mcp_json.display()
                    ));
                }
            }
            layers.push(("project", approved));
        } else {
            out.skipped
                .push(format!("{}: no `mcpServers` object", mcp_json.display()));
        }
    }

    // 3. user, minus the user-scope disable list.
    if let Some(j) = claude_json.as_ref() {
        let disabled: Vec<String> = j
            .get("disabledMcpServers")
            .and_then(Value::as_array)
            .map(|d| {
                d.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(user) = j.get("mcpServers").and_then(Value::as_object) {
            let mut kept = Map::new();
            for (name, config) in server_entries(user, &home.json, &mut out.skipped) {
                if disabled.contains(&name) {
                    out.skipped.push(format!(
                        "{}: `{name}` is in disabledMcpServers",
                        home.json.display()
                    ));
                } else {
                    kept.insert(name, config);
                }
            }
            layers.push(("user", kept));
        }
    }

    // 4. plugins that are enabled, user-scoped or installed for this project.
    let mut enabled_plugins: BTreeMap<String, bool> = BTreeMap::new();
    let user_settings = home.config_dir.join("settings.json");
    let mut settings_in_order: Vec<Map<String, Value>> = Vec::new();
    if let Some(doc) = read_object(files, &user_settings, &mut out.skipped) {
        settings_in_order.push(doc);
    }
    settings_in_order.extend(settings_docs);
    for doc in &settings_in_order {
        if let Some(enabled) = doc.get("enabledPlugins").and_then(Value::as_object) {
            for (plugin, on) in enabled {
                if let Some(on) = on.as_bool() {
                    enabled_plugins.insert(plugin.clone(), on);
                }
            }
        }
    }
    let installed = home
        .config_dir
        .join("plugins")
        .join("installed_plugins.json");
    if let Some(doc) = read_object(files, &installed, &mut out.skipped) {
        let mut plugin_servers = Map::new();
        if let Some(plugins) = doc.get("plugins").and_then(Value::as_object) {
            for (full_name, entries) in plugins {
                if enabled_plugins.get(full_name) != Some(&true) {
                    continue;
                }
                let plugin = full_name.split('@').next().unwrap_or(full_name);
                for entry in entries.as_array().into_iter().flatten() {
                    let applies = match entry.get("scope").and_then(Value::as_str) {
                        Some("project") => entry
                            .get("projectPath")
                            .and_then(Value::as_str)
                            .is_some_and(|p| {
                                same_path(p, &cwd.to_string_lossy(), case_insensitive_paths)
                            }),
                        _ => true,
                    };
                    if !applies {
                        continue;
                    }
                    let Some(install) = entry.get("installPath").and_then(Value::as_str) else {
                        continue;
                    };
                    let manifest = PathBuf::from(install).join(".mcp.json");
                    let Some(text) = files.read(&manifest) else {
                        continue;
                    };
                    let parsed: Value = match serde_json::from_str(&text) {
                        Ok(v) => v,
                        Err(e) => {
                            out.skipped.push(format!("{}: {e}", manifest.display()));
                            continue;
                        }
                    };
                    // Bare map or `{ "mcpServers": {…} }` — both shapes ship.
                    let servers = parsed
                        .get("mcpServers")
                        .and_then(Value::as_object)
                        .or_else(|| parsed.as_object())
                        .cloned()
                        .unwrap_or_default();
                    for (server, config) in server_entries(&servers, &manifest, &mut out.skipped) {
                        plugin_servers
                            .entry(format!("plugin:{plugin}:{server}"))
                            .or_insert(config);
                    }
                }
            }
        }
        layers.push(("plugins", plugin_servers));
    }

    // Merge: the first layer to name a server owns it, whole.
    for (_, layer) in layers {
        for (name, config) in layer {
            out.servers.entry(name).or_insert(config);
        }
    }
    for (_, config) in out.servers.iter_mut() {
        expand_env(config, env);
    }
    out
}

/// Lay `session` (CADRE's own `SpawnArgs.mcpServers`) over `ambient`: the session's entry wins a
/// name, whole — the position `--mcp-config` was measured to take against the CLI's own files.
#[must_use]
pub fn merge_session_over(
    ambient: Map<String, Value>,
    session: Map<String, Value>,
) -> Map<String, Value> {
    let mut out = ambient;
    for (name, config) in session {
        out.insert(name, config);
    }
    out
}

/// The three approval fields, unioned across every place the CLI keeps them.
#[derive(Debug, Default)]
struct Approvals {
    all: bool,
    enabled: Vec<String>,
    disabled: Vec<String>,
}

impl Approvals {
    fn absorb(&mut self, doc: &Map<String, Value>) {
        if doc
            .get("enableAllProjectMcpServers")
            .and_then(Value::as_bool)
            == Some(true)
        {
            self.all = true;
        }
        for (key, into) in [
            ("enabledMcpjsonServers", &mut self.enabled),
            ("disabledMcpjsonServers", &mut self.disabled),
        ] {
            if let Some(list) = doc.get(key).and_then(Value::as_array) {
                into.extend(list.iter().filter_map(Value::as_str).map(str::to_string));
            }
        }
    }

    /// Disabled wins over everything; otherwise enabled by name or by the blanket flag.
    fn allows(&self, name: &str) -> bool {
        if self.disabled.iter().any(|d| d == name) {
            return false;
        }
        self.all || self.enabled.iter().any(|e| e == name)
    }
}

fn read_object(
    files: &dyn FileReader,
    path: &Path,
    skipped: &mut Vec<String>,
) -> Option<Map<String, Value>> {
    let text = files.read(path)?;
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Some(map),
        Ok(_) => {
            skipped.push(format!("{}: not a JSON object", path.display()));
            None
        }
        Err(e) => {
            skipped.push(format!("{}: {e}", path.display()));
            None
        }
    }
}

/// The object-valued entries of a server map; anything else is recorded and dropped on its own.
///
/// **Only the shape is checked, deliberately.** An object with the wrong fields inside — `command:
/// 42`, a URL with no `type` — is passed through, because the CLI validates `--mcp-config` entries
/// itself and, since 2.1.219, *skips* an invalid one and reports it in `system/init`'s
/// `mcp_server_errors` (which the normalizer turns into a `failed` roster row) rather than refusing
/// to start. Validating here would make CADRE's idea of a valid server the one that counts, and
/// the vendor's is the one that does; the spawn does not fail either way. (An independent review
/// proposed the stricter check; rejected on that measurement.)
fn server_entries(
    map: &Map<String, Value>,
    from: &Path,
    skipped: &mut Vec<String>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (name, config) in map {
        if config.is_object() {
            out.insert(name.clone(), config.clone());
        } else {
            skipped.push(format!("{}: `{name}` is not an object", from.display()));
        }
    }
    out
}

/// Every `projects` entry that names `cwd`, exact spelling first and the rest in a stable order —
/// so the result does not depend on `serde_json::Map`'s iteration order, which is insertion order
/// when any crate in the build turns on `preserve_order`.
fn project_entries_for(
    projects: &Map<String, Value>,
    cwd: &Path,
    case_insensitive: bool,
) -> Vec<Map<String, Value>> {
    let wanted = cwd.to_string_lossy();
    let mut matches: Vec<(&String, &Map<String, Value>)> = projects
        .iter()
        .filter(|(key, _)| same_path(key, &wanted, case_insensitive))
        .filter_map(|(key, value)| value.as_object().map(|entry| (key, entry)))
        .collect();
    matches.sort_by(|(a, _), (b, _)| {
        // The spelling the CLI would itself look up (`process.cwd()`) comes first; ties by name.
        (a.as_str() != wanted)
            .cmp(&(b.as_str() != wanted))
            .then_with(|| a.cmp(b))
    });
    matches
        .into_iter()
        .map(|(_, entry)| entry.clone())
        .collect()
}

/// Two path spellings of one directory: separators normalised, one trailing separator forgiven,
/// case folded when the platform does.
fn same_path(a: &str, b: &str, case_insensitive: bool) -> bool {
    let norm = |s: &str| {
        let s = s.replace('\\', "/");
        let s = s.strip_suffix('/').unwrap_or(&s).to_string();
        if case_insensitive {
            s.to_lowercase()
        } else {
            s
        }
    };
    norm(a) == norm(b)
}

/// `${VAR}` and `${VAR:-default}`, in every string of the value, from `env`. An unset variable with
/// no default is left as written, so the failure lands in the roster instead of vanishing.
fn expand_env(value: &mut Value, env: &BTreeMap<String, String>) {
    match value {
        Value::String(s) => {
            if s.contains("${") {
                *s = expand_str(s, env);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| expand_env(v, env)),
        Value::Object(map) => map.values_mut().for_each(|v| expand_env(v, env)),
        _ => {}
    }
}

/// Shell semantics, as far as they apply: `${VAR}`; `${VAR:-default}` where the default is taken
/// when `VAR` is unset **or empty**; a default may itself contain a reference (`${A:-${B}/bin}`),
/// so the closing brace is found by depth rather than by the first `}`. An unset variable with no
/// default stays literal. (The empty-variable and nesting rules were raised by an independent
/// review; the CLI's own documentation states neither, and shell behaviour is what a person who
/// wrote the reference will have expected.)
fn expand_str(s: &str, env: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = matching_brace(after) else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &after[..end];
        let (name, default) = match inner.find(":-") {
            Some(at) => (&inner[..at], Some(&inner[at + 2..])),
            None => (inner, None),
        };
        match (env.get(name), default) {
            // `:-` treats empty as unset; a bare reference to an empty variable is empty.
            (Some(v), Some(d)) if v.is_empty() => out.push_str(&expand_str(d, env)),
            (Some(v), _) => out.push_str(v),
            (None, Some(d)) => out.push_str(&expand_str(d, env)),
            (None, None) => out.push_str(&rest[start..start + 2 + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The index of the `}` that closes a reference whose `${` has just been consumed, skipping any
/// nested `${…}`. `None` when unterminated.
fn matching_brace(after: &str) -> Option<usize> {
    let mut depth = 0usize;
    let bytes = after.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                depth += 1;
                i += 2;
                continue;
            }
            b'}' if depth == 0 => return Some(i),
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// The user's home, resolved as `cadre_daemon_support::home::home_dir` does — restated here rather
/// than depended on, because that crate's tree is the store's and this crate keeps its
/// dependencies few (see `Cargo.toml`'s header). Ten lines, and the fence below keeps them equal.
fn home_dir(env: &BTreeMap<String, String>) -> PathBuf {
    let non_empty = |key: &str| env.get(key).filter(|v| !v.is_empty()).cloned();
    if cfg!(windows) {
        if let Some(profile) = non_empty("USERPROFILE") {
            return PathBuf::from(profile);
        }
        if let (Some(drive), Some(path)) = (non_empty("HOMEDRIVE"), non_empty("HOMEPATH")) {
            return PathBuf::from(format!("{drive}{path}"));
        }
    }
    non_empty("HOME").map_or_else(PathBuf::new, PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    /// A filesystem of strings. Paths are compared after slash normalisation so a fixture written
    /// with `/` is found by a `PathBuf` joined with `\`.
    struct Files(HashMap<String, String>);

    impl Files {
        fn new(entries: &[(&str, Value)]) -> Self {
            Self(
                entries
                    .iter()
                    .map(|(p, v)| (norm(p), v.to_string()))
                    .collect(),
            )
        }
        fn with_text(mut self, path: &str, text: &str) -> Self {
            self.0.insert(norm(path), text.to_string());
            self
        }
    }

    fn norm(p: &str) -> String {
        p.replace('\\', "/").to_lowercase()
    }

    impl FileReader for Files {
        fn read(&self, path: &Path) -> Option<String> {
            self.0.get(&norm(&path.to_string_lossy())).cloned()
        }
    }

    const CWD: &str = "C:/work/proj";

    fn home() -> ClaudeHome {
        ClaudeHome {
            config_dir: PathBuf::from("C:/Users/ann/.claude"),
            json: PathBuf::from("C:/Users/ann/.claude.json"),
        }
    }

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn read(files: &Files) -> AmbientMcp {
        ambient_mcp_servers(files, &home(), Path::new(CWD), &env(&[]), true)
    }

    /// Sorted: `serde_json::Map` keeps insertion order when any crate in the build turns on
    /// `preserve_order`, and which crates are built together is not this test's business.
    fn names(out: &AmbientMcp) -> Vec<&str> {
        let mut names: Vec<&str> = out.servers.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn nothing_on_disk_is_an_empty_map_and_no_complaint() {
        let out = read(&Files::new(&[]));
        assert_eq!(out, AmbientMcp::default());
    }

    /// The real shape of this machine's `~/.claude.json`, cut down: user servers with and without
    /// `type`, a `disabledMcpServers` list, and the same project under both slash spellings.
    #[test]
    fn user_scope_servers_load_minus_the_disabled_list() {
        let files = Files::new(&[(
            "C:/Users/ann/.claude.json",
            json!({
                "mcpServers": {
                    "perforce": { "type": "stdio", "command": "C:\\tools\\p4-mcp-server.exe" },
                    "monolith": { "command": "python.exe", "args": ["proxy.py"] },
                    "pycharm": { "url": "http://127.0.0.1:64462/stream", "type": "http" },
                },
                "disabledMcpServers": ["monolith"],
                "projects": {},
            }),
        )]);
        let out = read(&files);
        assert_eq!(names(&out), ["perforce", "pycharm"]);
        assert_eq!(
            out.servers["perforce"]["command"],
            json!("C:\\tools\\p4-mcp-server.exe")
        );
        assert_eq!(
            out.skipped,
            vec!["C:/Users/ann/.claude.json: `monolith` is in disabledMcpServers"]
        );
    }

    #[test]
    fn local_scope_is_found_under_either_slash_spelling_and_wins_over_user() {
        let files = Files::new(&[(
            "C:/Users/ann/.claude.json",
            json!({
                "mcpServers": { "shared": { "command": "user-copy" }, "only-user": { "command": "u" } },
                "projects": {
                    "C:\\work\\proj": { "mcpServers": { "shared": { "command": "local-copy" }, "unreal": { "command": "ue" } } },
                    "C:/work/other": { "mcpServers": { "elsewhere": { "command": "x" } } },
                },
            }),
        )]);
        let out = read(&files);
        assert_eq!(names(&out), ["only-user", "shared", "unreal"]);
        assert_eq!(
            out.servers["shared"]["command"],
            json!("local-copy"),
            "whole entry from the higher scope"
        );
        // Case, too, on Windows: the CLI's keys keep whatever case the shell used.
        let upper =
            ambient_mcp_servers(&files, &home(), Path::new("c:/WORK/proj/"), &env(&[]), true);
        assert!(upper.servers.contains_key("unreal"), "{upper:?}");
        let exact =
            ambient_mcp_servers(&files, &home(), Path::new("c:/WORK/proj"), &env(&[]), false);
        assert!(
            !exact.servers.contains_key("unreal"),
            "case-sensitive platforms compare exactly"
        );
    }

    /// `.mcp.json` needs approval, and the approval can come from either of the two places the CLI
    /// keeps it. Disabled wins wherever it is said.
    #[test]
    fn project_scope_loads_only_approved_servers() {
        let mcp = json!({ "mcpServers": {
            "a": { "command": "a" }, "b": { "command": "b" }, "c": { "command": "c" }, "d": { "command": "d" },
        } });
        // Approved by name in ~/.claude.json's project entry.
        let files = Files::new(&[
            ("C:/work/proj/.mcp.json", mcp.clone()),
            (
                "C:/Users/ann/.claude.json",
                json!({ "projects": { "C:/work/proj": { "enabledMcpjsonServers": ["a"] } } }),
            ),
        ]);
        assert_eq!(names(&read(&files)), ["a"]);

        // Approved by the blanket flag in settings.local.json, minus one disabled in settings.json.
        let files = Files::new(&[
            ("C:/work/proj/.mcp.json", mcp.clone()),
            (
                "C:/work/proj/.claude/settings.local.json",
                json!({ "enableAllProjectMcpServers": true }),
            ),
            (
                "C:/work/proj/.claude/settings.json",
                json!({ "disabledMcpjsonServers": ["c"] }),
            ),
        ]);
        let out = read(&files);
        assert_eq!(names(&out), ["a", "b", "d"]);
        assert!(
            out.skipped
                .iter()
                .any(|s| s.contains("`c` is not approved")),
            "{:?}",
            out.skipped
        );

        // Enabled in one place and disabled in another: disabled wins.
        let files = Files::new(&[
            ("C:/work/proj/.mcp.json", mcp),
            (
                "C:/Users/ann/.claude.json",
                json!({ "projects": { "C:/work/proj": { "enabledMcpjsonServers": ["a", "b"] } } }),
            ),
            (
                "C:/work/proj/.claude/settings.local.json",
                json!({ "disabledMcpjsonServers": ["b"] }),
            ),
        ]);
        assert_eq!(names(&read(&files)), ["a"]);

        // No approval anywhere: nothing loads, and each refusal is recorded.
        let files = Files::new(&[(
            "C:/work/proj/.mcp.json",
            json!({ "mcpServers": { "a": { "command": "a" } } }),
        )]);
        let out = read(&files);
        assert!(out.servers.is_empty());
        assert_eq!(out.skipped.len(), 1);
    }

    /// The real plugin layout: `installed_plugins.json` entries per scope, `.mcp.json` at the
    /// install root as a bare map (playwright) or under `mcpServers`, enabled via settings, named
    /// `plugin:<plugin>:<server>` with the marketplace suffix dropped.
    #[test]
    fn plugin_servers_load_for_enabled_plugins_that_apply_here() {
        let files = Files::new(&[
            (
                "C:/Users/ann/.claude/settings.json",
                json!({ "enabledPlugins": {
                "playwright@claude-plugins-official": true,
                "github@claude-plugins-official": true,
                "unreal@some-market": true,
                "off@claude-plugins-official": false,
            } }),
            ),
            (
                "C:/Users/ann/.claude/plugins/installed_plugins.json",
                json!({ "version": 2, "plugins": {
                "playwright@claude-plugins-official": [{ "scope": "user", "installPath": "C:\\Users\\ann\\.claude\\plugins\\cache\\pw\\1.0.0" }],
                "github@claude-plugins-official": [{ "scope": "user", "installPath": "C:/Users/ann/.claude/plugins/cache/gh/1.0.0" }],
                "unreal@some-market": [
                    { "scope": "project", "projectPath": "E:\\Perforce\\Game", "installPath": "C:/Users/ann/.claude/plugins/cache/ue/1" },
                    { "scope": "project", "projectPath": "C:\\work\\proj", "installPath": "C:/Users/ann/.claude/plugins/cache/ue/1" },
                ],
                "off@claude-plugins-official": [{ "scope": "user", "installPath": "C:/Users/ann/.claude/plugins/cache/off/1" }],
                "no-mcp@claude-plugins-official": [{ "scope": "user", "installPath": "C:/Users/ann/.claude/plugins/cache/nomcp/1" }],
            } }),
            ),
            (
                "C:/Users/ann/.claude/plugins/cache/pw/1.0.0/.mcp.json",
                json!({ "playwright": { "command": "npx", "args": ["@playwright/mcp@latest"] } }),
            ),
            (
                "C:/Users/ann/.claude/plugins/cache/gh/1.0.0/.mcp.json",
                json!({ "mcpServers": { "github": { "type": "http", "url": "https://api.githubcopilot.com/mcp/" } } }),
            ),
            (
                "C:/Users/ann/.claude/plugins/cache/ue/1/.mcp.json",
                json!({ "unreal": { "command": "ue-mcp" } }),
            ),
            (
                "C:/Users/ann/.claude/plugins/cache/off/1/.mcp.json",
                json!({ "off": { "command": "never" } }),
            ),
        ]);
        let out = read(&files);
        assert_eq!(
            names(&out),
            [
                "plugin:github:github",
                "plugin:playwright:playwright",
                "plugin:unreal:unreal"
            ],
            "{:?}",
            out.skipped
        );
        assert_eq!(
            out.servers["plugin:playwright:playwright"]["args"],
            json!(["@playwright/mcp@latest"])
        );

        // Another directory: the project-scoped plugin no longer applies.
        let elsewhere =
            ambient_mcp_servers(&files, &home(), Path::new("C:/other"), &env(&[]), true);
        assert_eq!(
            names(&elsewhere),
            ["plugin:github:github", "plugin:playwright:playwright"]
        );
    }

    #[test]
    fn the_scopes_stack_local_over_project_over_user_over_plugins() {
        let files = Files::new(&[
            (
                "C:/Users/ann/.claude.json",
                json!({
                    "mcpServers": { "x": { "command": "user" }, "y": { "command": "user" }, "z": { "command": "user" } },
                    "projects": { "C:/work/proj": {
                        "mcpServers": { "x": { "command": "local" } },
                        "enableAllProjectMcpServers": true,
                    } },
                }),
            ),
            (
                "C:/work/proj/.mcp.json",
                json!({ "mcpServers": { "x": { "command": "project" }, "y": { "command": "project" } } }),
            ),
            (
                "C:/Users/ann/.claude/settings.json",
                json!({ "enabledPlugins": { "p@m": true } }),
            ),
            (
                "C:/Users/ann/.claude/plugins/installed_plugins.json",
                json!({ "plugins": { "p@m": [{ "scope": "user", "installPath": "C:/p" }] } }),
            ),
            ("C:/p/.mcp.json", json!({ "q": { "command": "plugin" } })),
        ]);
        let out = read(&files);
        assert_eq!(out.servers["x"]["command"], json!("local"));
        assert_eq!(out.servers["y"]["command"], json!("project"));
        assert_eq!(out.servers["z"]["command"], json!("user"));
        assert_eq!(out.servers["plugin:p:q"]["command"], json!("plugin"));
    }

    #[test]
    fn the_session_lays_over_the_ambient_set_and_wins_a_name() {
        let ambient: Map<String, Value> =
            json!({ "a": { "command": "ambient" }, "b": { "command": "ambient" } })
                .as_object()
                .unwrap()
                .clone();
        let session: Map<String, Value> =
            json!({ "b": { "command": "session" }, "c": { "command": "session" } })
                .as_object()
                .unwrap()
                .clone();
        let merged = merge_session_over(ambient, session);
        let mut keys: Vec<&String> = merged.keys().collect();
        keys.sort();
        assert_eq!(keys, ["a", "b", "c"]);
        assert_eq!(merged["b"]["command"], json!("session"));
    }

    /// The `.mcp.json` syntax, expanded from the child's environment, everywhere a string sits.
    #[test]
    fn environment_references_expand_and_unset_ones_stay_visible() {
        let files = Files::new(&[
            (
                "C:/Users/ann/.claude.json",
                json!({ "projects": { "C:/work/proj": { "enableAllProjectMcpServers": true } } }),
            ),
            (
                "C:/work/proj/.mcp.json",
                json!({ "mcpServers": { "gh": {
                "type": "http", "url": "${GH_URL:-https://api.githubcopilot.com/mcp/}",
                "headers": { "Authorization": "Bearer ${GITHUB_PERSONAL_ACCESS_TOKEN}" },
                "args": ["--home", "${HOME}", "${MISSING}"],
            } } }),
            ),
        ]);
        let out = ambient_mcp_servers(
            &files,
            &home(),
            Path::new(CWD),
            &env(&[
                ("GITHUB_PERSONAL_ACCESS_TOKEN", "ghp_x"),
                ("HOME", "/home/ann"),
            ]),
            true,
        );
        let gh = &out.servers["gh"];
        assert_eq!(
            gh["url"],
            json!("https://api.githubcopilot.com/mcp/"),
            "default taken when unset"
        );
        assert_eq!(gh["headers"]["Authorization"], json!("Bearer ghp_x"));
        assert_eq!(
            gh["args"],
            json!(["--home", "/home/ann", "${MISSING}"]),
            "unset without default stays literal"
        );
    }

    #[test]
    fn a_file_that_is_not_json_is_skipped_with_its_error_and_nothing_else_is_lost() {
        let files = Files::new(&[(
            "C:/Users/ann/.claude.json",
            json!({ "mcpServers": { "ok": { "command": "ok" }, "bad": "not an object" } }),
        )])
        .with_text("C:/work/proj/.mcp.json", "{ this is not json");
        let out = read(&files);
        assert_eq!(names(&out), ["ok"]);
        assert_eq!(out.skipped.len(), 2, "{:?}", out.skipped);
        assert!(out.skipped.iter().any(|s| s.contains(".mcp.json")));
        assert!(out
            .skipped
            .iter()
            .any(|s| s.contains("`bad` is not an object")));
    }

    #[test]
    fn the_config_dir_moves_with_the_environment_variable() {
        let plain = ClaudeHome::from_env(&env(&[
            ("USERPROFILE", "C:\\Users\\ann"),
            ("HOME", "/home/ann"),
        ]));
        let expected_home = if cfg!(windows) {
            PathBuf::from("C:\\Users\\ann")
        } else {
            PathBuf::from("/home/ann")
        };
        assert_eq!(plain.config_dir, expected_home.join(".claude"));
        assert_eq!(plain.json, expected_home.join(".claude.json"));

        let moved = ClaudeHome::from_env(&env(&[
            ("CLAUDE_CONFIG_DIR", "D:/cfg"),
            ("USERPROFILE", "C:\\Users\\ann"),
        ]));
        assert_eq!(moved.config_dir, PathBuf::from("D:/cfg"));
        assert_eq!(moved.json, PathBuf::from("D:/cfg").join(".claude.json"));
    }

    #[test]
    fn expand_str_handles_the_edges() {
        let e = env(&[("A", "1"), ("EMPTY", ""), ("HOME", "/home/ann")]);
        assert_eq!(expand_str("${A}${A}", &e), "11");
        assert_eq!(
            expand_str("x${A", &e),
            "x${A",
            "an unterminated reference is left alone"
        );
        assert_eq!(
            expand_str("${B:-}", &e),
            "",
            "an empty default is a default"
        );
        assert_eq!(
            expand_str("${B:-a:-b}", &e),
            "a:-b",
            "only the first `:-` splits"
        );
        assert_eq!(expand_str("plain", &e), "plain");
        // Shell semantics, raised by an independent review: empty is unset for `:-`, and a default
        // may nest a reference — so the closing brace is the matching one, not the first one.
        assert_eq!(expand_str("${EMPTY:-fallback}", &e), "fallback");
        assert_eq!(
            expand_str("${EMPTY}", &e),
            "",
            "no default: empty stays empty"
        );
        assert_eq!(expand_str("${ROOT:-${HOME}/bin}", &e), "/home/ann/bin");
        assert_eq!(expand_str("${ROOT:-${NOPE:-x}}/y", &e), "x/y");
        assert_eq!(
            expand_str("${A:-${HOME}}", &e),
            "1",
            "a set variable never reaches its default"
        );
    }

    /// The real split on this machine: one spelling of the same directory carries the approvals,
    /// the other carries empty lists (and, in this fixture, a local server). Reading only the
    /// first match would lose one or the other depending on map order. (Raised by an independent
    /// review.)
    #[test]
    fn both_spellings_of_one_directory_are_read_together() {
        let files = Files::new(&[
            (
                "C:/Users/ann/.claude.json",
                json!({ "projects": {
                "C:/work/proj": { "mcpServers": { "local-a": { "command": "a" } }, "enabledMcpjsonServers": [], "disabledMcpjsonServers": [] },
                "C:\\work\\proj": { "enabledMcpjsonServers": ["project-b"], "disabledMcpjsonServers": ["project-c"] },
            } }),
            ),
            (
                "C:/work/proj/.mcp.json",
                json!({ "mcpServers": { "project-b": { "command": "b" }, "project-c": { "command": "c" } } }),
            ),
        ]);
        let out = read(&files);
        assert_eq!(names(&out), ["local-a", "project-b"], "{:?}", out.skipped);

        // When both spellings define the same local server, the CLI's own spelling — the cwd as
        // passed — wins, whichever the file happened to list first.
        let files = Files::new(&[(
            "C:/Users/ann/.claude.json",
            json!({ "projects": {
                "C:\\work\\proj": { "mcpServers": { "x": { "command": "backslash-copy" } } },
                "C:/work/proj": { "mcpServers": { "x": { "command": "slash-copy" } } },
            } }),
        )]);
        let slash =
            ambient_mcp_servers(&files, &home(), Path::new("C:/work/proj"), &env(&[]), true);
        assert_eq!(slash.servers["x"]["command"], json!("slash-copy"));
        let back = ambient_mcp_servers(
            &files,
            &home(),
            Path::new("C:\\work\\proj"),
            &env(&[]),
            true,
        );
        assert_eq!(back.servers["x"]["command"], json!("backslash-copy"));
    }
}
