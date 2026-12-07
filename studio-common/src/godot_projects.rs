use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{StudioError, StudioResult};

pub fn contained(root: &Path, relative: &str) -> StudioResult<PathBuf> {
    let relative = relative.strip_prefix("res://").unwrap_or(relative);
    if relative.is_empty()
        || relative.contains('\\')
        || relative.contains(':')
        || Path::new(relative).components().any(|p| {
            matches!(
                p,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(StudioError::new(
            "INVALID_PATH",
            "Choose a path inside this project.",
        ));
    }
    let root = root.canonicalize().map_err(io_error)?;
    let path = root.join(relative).canonicalize().map_err(io_error)?;
    if !path.starts_with(&root) {
        return Err(StudioError::new(
            "INVALID_PATH",
            "The path leaves the authorized project.",
        ));
    }
    Ok(path)
}

fn io_error(error: std::io::Error) -> StudioError {
    StudioError::recoverable("PROJECT_IO", error.to_string())
}

pub fn resolve_directory(root: &Path, path: &str) -> StudioResult<Value> {
    let root = root.canonicalize().map_err(io_error)?;
    let selected = Path::new(path);
    if !selected.is_absolute() {
        return Err(StudioError::new(
            "INVALID_PATH",
            "Select an absolute directory.",
        ));
    }
    let selected = selected.canonicalize().map_err(io_error)?;
    if !selected.starts_with(root) || !selected.is_dir() {
        return Err(StudioError::new(
            "INVALID_PATH",
            "Choose a directory inside the registered project.",
        ));
    }
    Ok(json!({"path":selected}))
}

fn read_project_config(project: &Path) -> StudioResult<String> {
    let config = contained(project, "project.godot")?;
    let metadata = std::fs::metadata(&config).map_err(io_error)?;
    if !metadata.is_file() || metadata.len() > 1024 * 1024 {
        return Err(StudioError::new(
            "INVALID_PROJECT",
            "project.godot must be a regular file smaller than 1 MiB.",
        ));
    }
    std::fs::read_to_string(config).map_err(io_error)
}

fn setting(source: &str, key: &str) -> Option<String> {
    source.lines().find_map(|line| {
        let (name, value) = line.trim().split_once('=')?;
        (name.trim() == key)
            .then(|| serde_json::from_str::<String>(value.trim()).ok())
            .flatten()
    })
}

fn wire_relative_path(relative: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                let text = part.to_str()?;
                if text.is_empty() || text.contains(['/', '\\', ':']) {
                    return None;
                }
                parts.push(text);
            }
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

pub fn list_projects(root: &Path) -> StudioResult<Value> {
    let root = root.canonicalize().map_err(io_error)?;
    let mut projects = Vec::new();
    let mut queue = vec![(root.clone(), 0)];
    let mut visited = 0;
    while let Some((dir, depth)) = queue.pop() {
        visited += 1;
        if visited > 5_000 {
            break;
        }
        let config = dir.join("project.godot");
        if config.is_file() {
            let Some(relative) = wire_relative_path(dir.strip_prefix(&root).unwrap()) else {
                continue;
            };
            let source = read_project_config(&dir)?;
            let id = if relative.is_empty() { "." } else { &relative };
            projects.push(json!({"id":id,"relativePath":id,
                "name":setting(&source,"config/name").unwrap_or_else(|| dir.file_name().unwrap_or_default().to_string_lossy().into()),
                "mainScene":setting(&source,"run/main_scene")}));
            continue;
        }
        if depth < 3 {
            for entry in std::fs::read_dir(&dir).map_err(io_error)?.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with('.')
                    || matches!(name.as_ref(), "node_modules" | "target" | "vendor")
                {
                    continue;
                }
                // Do not traverse directory symlinks, including cycles within the workspace.
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    queue.push((entry.path(), depth + 1));
                }
            }
        }
    }
    projects.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(json!({"projects":projects}))
}

pub fn project(root: &Path, id: &str) -> StudioResult<PathBuf> {
    let path = contained(root, id)?;
    let config = contained(&path, "project.godot")?;
    if !config.is_file() {
        return Err(StudioError::new(
            "PROJECT_REQUIRED",
            "This directory has no project.godot.",
        ));
    }
    Ok(path)
}

pub fn list_scenes(root: &Path, project_id: &str) -> StudioResult<Value> {
    let project = project(root, project_id)?;
    let config = read_project_config(&project)?;
    let main = setting(&config, "run/main_scene");
    let mut scenes = Vec::new();
    let mut queue = vec![(project.clone(), 0)];
    let mut visited = 0;
    while let Some((dir, depth)) = queue.pop() {
        for entry in std::fs::read_dir(dir).map_err(io_error)?.flatten() {
            visited += 1;
            if visited > 50_000 || scenes.len() >= 5_000 {
                return Err(StudioError::new(
                    "PROJECT_TOO_LARGE",
                    "Scene discovery exceeded its file limit.",
                ));
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.')
                || matches!(name.as_str(), "node_modules" | "target" | "vendor")
            {
                continue;
            }
            let kind = entry.file_type().map_err(io_error)?;
            if kind.is_dir() && depth < 32 {
                queue.push((entry.path(), depth + 1));
            }
            if kind.is_file()
                && matches!(
                    entry.path().extension().and_then(|s| s.to_str()),
                    Some("tscn" | "scn")
                )
            {
                let Some(rel) = wire_relative_path(entry.path().strip_prefix(&project).unwrap())
                else {
                    continue;
                };
                let relative = format!("res://{rel}");
                scenes.push(
                    json!({"path":relative,"name":name,"isMain":main.as_deref()==Some(&relative)}),
                );
            }
        }
    }
    scenes.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(json!({"scenes":scenes}))
}

const VALUES_MAX_BYTES: u64 = 256 * 1024;
const VALUES_MAX_GROUPS: usize = 128;
const VALUES_MAX_PER_GROUP: usize = 512;
const VALUES_MAX_ID_CHARS: usize = 64;
const VALUES_MAX_VALUE_CHARS: usize = 4 * 1024;

fn bounded_label(value: Option<&Value>, max: usize) -> Option<String> {
    let text = value?
        .as_str()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then(|| text.chars().take(max).collect())
}

fn value_data(value: &Value) -> bool {
    value.is_string() || value.is_boolean() || value.as_f64().is_some_and(f64::is_finite)
}

fn bounded_id(value: &str) -> String {
    value.chars().take(VALUES_MAX_ID_CHARS).collect()
}

fn bounded_value(value: &Value) -> Value {
    match value {
        Value::String(value) => Value::String(value.chars().take(VALUES_MAX_VALUE_CHARS).collect()),
        _ => value.clone(),
    }
}

/// Read a game's optional tuning values without executing its code. The file is intentionally
/// treated as untrusted project data: the response is bounded and contains only primitive values.
pub fn values(root: &Path, project_id: &str) -> StudioResult<Value> {
    let project = project(root, project_id)?;
    for relative in ["data/values.json", "public/data/values.json"] {
        let path = project.join(relative);
        if !path.exists() {
            continue;
        }
        let path = contained(&project, relative)?;
        let metadata = std::fs::metadata(&path).map_err(io_error)?;
        if !metadata.is_file() {
            continue;
        }
        if metadata.len() > VALUES_MAX_BYTES {
            return Ok(json!({"file":relative,"groups":[],"problem":"too-large"}));
        }
        let bytes = std::fs::read(&path).map_err(io_error)?;
        // The metadata check above prevents ordinary oversized reads. Recheck the
        // bytes because the owner can replace or grow the file between metadata
        // and read; never parse or return an over-cap snapshot.
        if bytes.len() as u64 > VALUES_MAX_BYTES {
            return Ok(json!({"file":relative,"groups":[],"problem":"too-large"}));
        }
        let version = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let root_value: Value = match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(_) => {
                return Ok(
                    json!({"file":relative,"version":version,"groups":[],"problem":"not-json"}),
                )
            }
        };
        let Some(groups_object) = root_value.as_object() else {
            return Ok(
                json!({"file":relative,"version":version,"groups":[],"problem":"not-object"}),
            );
        };
        let mut groups = Vec::new();
        for (group_id, group) in groups_object.iter().take(VALUES_MAX_GROUPS) {
            let Some(group) = group.as_object() else {
                continue;
            };
            let wrapped = group.get("values").and_then(Value::as_object);
            let entries = wrapped.unwrap_or(group);
            let mut values = Vec::new();
            for (key, entry) in entries.iter().take(VALUES_MAX_PER_GROUP) {
                // In a flat group, `name` labels the group and is not a value.
                if wrapped.is_none() && key == "name" {
                    continue;
                }
                let (value, meta) = if let Some(object) = entry.as_object() {
                    (object.get("value"), Some(object))
                } else {
                    (Some(entry), None)
                };
                let Some(value) = value.filter(|value| value_data(value)) else {
                    continue;
                };
                let value = bounded_value(value);
                let mut row = json!({
                    "path": format!("{}.{}", bounded_id(group_id), bounded_id(key)), "key": bounded_id(key), "value": value,
                    "name": bounded_label(meta.and_then(|m| m.get("name")), 60),
                    "unit": bounded_label(meta.and_then(|m| m.get("unit")), 12),
                    "note": bounded_label(meta.and_then(|m| m.get("note")), 300),
                    "when": if meta.and_then(|m| m.get("when")).and_then(Value::as_str) == Some("restart") { "restart" } else { "live" },
                });
                for field in ["min", "max", "step"] {
                    if let Some(number) = meta
                        .and_then(|m| m.get(field))
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                    {
                        row[field] = json!(number);
                    }
                }
                if value.is_string() {
                    if let Some(choices) = meta
                        .and_then(|m| m.get("choices"))
                        .and_then(Value::as_array)
                    {
                        let choices: Vec<String> = choices
                            .iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().chars().take(60).collect())
                            .filter(|s: &String| !s.is_empty())
                            .take(24)
                            .collect();
                        if !choices.is_empty() {
                            row["choices"] = json!(choices);
                        }
                    }
                }
                values.push(row);
            }
            if !values.is_empty() {
                groups.push(json!({"id":bounded_id(group_id),"name":bounded_label(group.get("name"), 60),"values":values}));
            }
        }
        let result =
            json!({"file":relative,"version":version,"groups":groups,"problem":Value::Null});
        if serde_json::to_vec(&result)
            .map_or(true, |encoded| encoded.len() > VALUES_MAX_BYTES as usize)
        {
            return Ok(
                json!({"file":relative,"version":version,"groups":[],"problem":"too-large"}),
            );
        }
        return Ok(result);
    }
    Ok(json!({"file":Value::Null,"version":Value::Null,"groups":[],"problem":Value::Null}))
}

pub async fn engine(configured: Option<&str>) -> StudioResult<(PathBuf, String)> {
    let paths = match configured.filter(|p| !p.trim().is_empty()) {
        Some(path) => vec![PathBuf::from(path)],
        // The one shared search (#1384): GODOT_BIN, PATH, then each package manager's layout.
        None => crate::godot_discovery::system_search_paths(),
    };
    for mut path in paths {
        if path.extension().is_some_and(|ext| ext == "app") {
            path = path.join("Contents/MacOS/Godot");
        }
        if !path.is_file() {
            continue;
        }
        // Import and play change cwd to the project. Resolve once so a relative
        // configured path or PATH entry cannot select a different executable there.
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        let mut cmd = cadre_process::tokio_command(&path);
        cmd.args(["--headless", "--version"]).kill_on_drop(true);
        if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
            let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if output.status.success() && supported_version(&version) {
                let mut help = cadre_process::tokio_command(&path);
                help.args(["--headless", "--help"]).kill_on_drop(true);
                if let Ok(Ok(output)) =
                    tokio::time::timeout(Duration::from_secs(5), help.output()).await
                {
                    // Export templates also list editor-only options in their help.
                    // The 4.7 build legend explicitly identifies the current binary.
                    if output.status.success()
                        && String::from_utf8_lossy(&output.stdout).contains("(this build = editor)")
                    {
                        return Ok((path, version));
                    }
                }
            }
            if configured.is_some_and(|p| !p.trim().is_empty()) {
                return Err(StudioError::recoverable(
                    "GODOT_VERSION",
                    format!("Godot Play requires an official stable Godot 4.7 editor binary; found {version}."),
                ));
            }
        }
    }
    Err(StudioError::recoverable(
        "GODOT_MISSING",
        "Install a Godot 4.7 editor binary or set its path in Godot Play settings.",
    ))
}

fn supported_version(version: &str) -> bool {
    version.starts_with("4.7.") && version.contains(".stable.official.")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn resolves_selected_aliases_without_leaving_the_registered_root() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let nested = root.path().join("games/猫咪");
        std::fs::create_dir_all(&nested).unwrap();
        let alias = outside.path().join("alias");
        std::os::unix::fs::symlink(root.path(), &alias).unwrap();
        assert_eq!(
            resolve_directory(root.path(), alias.join("games/猫咪").to_str().unwrap()).unwrap()
                ["path"],
            nested.canonicalize().unwrap().to_str().unwrap()
        );
        assert!(resolve_directory(root.path(), outside.path().to_str().unwrap()).is_err());
        assert!(resolve_directory(root.path(), ".").is_err());
        std::fs::write(root.path().join("file"), "").unwrap();
        assert!(
            resolve_directory(root.path(), root.path().join("file").to_str().unwrap()).is_err()
        );
    }
    #[test]
    fn accepts_only_the_supported_official_stable_series() {
        assert!(supported_version("4.7.stable.official.5b4e0cb0f"));
        assert!(supported_version("4.7.1.stable.official.abcdefghi"));
        for version in [
            "4.6.stable.official.abc",
            "4.8.stable.official.abc",
            "4.7.dev.official.abc",
            "4.7.stable.custom_build.abc",
        ] {
            assert!(!supported_version(version), "{version}");
        }
    }
    #[test]
    fn discovers_projects_without_writing_metadata_and_lists_scenes() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("game")).unwrap();
        std::fs::write(
            root.path().join("game/project.godot"),
            "config/name=\"Test\"\nrun/main_scene=\"res://main.tscn\"",
        )
        .unwrap();
        std::fs::write(root.path().join("game/main.tscn"), "[gd_scene]").unwrap();
        assert_eq!(
            list_projects(root.path()).unwrap()["projects"][0]["id"],
            "game"
        );
        assert_eq!(
            list_scenes(root.path(), "game").unwrap()["scenes"][0]["isMain"],
            true
        );
        assert!(!root.path().join("game/.ui-studio").exists());
    }
    #[test]
    fn reads_bounded_value_groups_and_reports_missing_files() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("game");
        std::fs::create_dir_all(project.join("data")).unwrap();
        std::fs::write(project.join("project.godot"), "config/name=\"Test\"\n").unwrap();
        std::fs::write(
            project.join("data/values.json"),
            r#"{"economy":{"name":"Economy","values":{"speed":{"value":2.5,"when":"restart","note":" tune carefully "},"ignored":{"value":null}}},"flat":{"name":"Flat","enabled":true}}"#,
        )
        .unwrap();
        let result = values(root.path(), "game").unwrap();
        assert_eq!(result["file"], "data/values.json");
        assert_eq!(result["version"].as_str().unwrap().len(), 64);
        assert_eq!(result["problem"], Value::Null);
        assert_eq!(result["groups"].as_array().unwrap().len(), 2);
        let speed = &result["groups"][0]["values"][0];
        assert_eq!(speed["path"], "economy.speed");
        assert_eq!(speed["when"], "restart");
        assert_eq!(speed["note"], "tune carefully");
        assert_eq!(result["groups"][1]["values"].as_array().unwrap().len(), 1);

        std::fs::remove_file(project.join("data/values.json")).unwrap();
        let missing = values(root.path(), "game").unwrap();
        assert_eq!(missing["file"], Value::Null);
        assert_eq!(missing["version"], Value::Null);
        assert_eq!(missing["problem"], Value::Null);
    }
    #[test]
    fn reports_malformed_and_oversized_value_files() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("game");
        std::fs::create_dir_all(project.join("data")).unwrap();
        std::fs::write(project.join("project.godot"), "config/name=\"Test\"\n").unwrap();
        std::fs::write(project.join("data/values.json"), b"not json").unwrap();
        assert_eq!(values(root.path(), "game").unwrap()["problem"], "not-json");
        std::fs::write(
            project.join("data/values.json"),
            vec![b'x'; VALUES_MAX_BYTES as usize + 1],
        )
        .unwrap();
        assert_eq!(values(root.path(), "game").unwrap()["problem"], "too-large");
    }
    #[test]
    fn bounds_untrusted_ids_and_primitive_strings() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("game");
        std::fs::create_dir_all(project.join("data")).unwrap();
        std::fs::write(project.join("project.godot"), "config/name=\"Test\"\n").unwrap();

        let group_id = "g".repeat(VALUES_MAX_ID_CHARS + 20);
        let key = "k".repeat(VALUES_MAX_ID_CHARS + 20);
        let value = "v".repeat(VALUES_MAX_VALUE_CHARS + 100);
        let payload = json!({group_id: {"values": {key: {"value": value}}}});
        std::fs::write(
            project.join("data/values.json"),
            serde_json::to_vec(&payload).unwrap(),
        )
        .unwrap();

        let result = values(root.path(), "game").unwrap();
        let group = &result["groups"][0];
        let row = &group["values"][0];
        assert_eq!(
            group["id"].as_str().unwrap().chars().count(),
            VALUES_MAX_ID_CHARS
        );
        assert_eq!(
            row["key"].as_str().unwrap().chars().count(),
            VALUES_MAX_ID_CHARS
        );
        assert_eq!(
            row["path"].as_str().unwrap().chars().count(),
            VALUES_MAX_ID_CHARS * 2 + 1
        );
        assert_eq!(
            row["value"].as_str().unwrap().chars().count(),
            VALUES_MAX_VALUE_CHARS
        );
        assert!(serde_json::to_vec(&result).unwrap().len() <= VALUES_MAX_BYTES as usize);
    }
    #[test]
    fn rejects_traversal_absolute_paths_and_symlink_escapes() {
        let root = tempfile::tempdir().unwrap();
        for path in ["../game", "/tmp", "C:\\game", "res://../game", ""] {
            assert!(contained(root.path(), path).is_err(), "{path}");
        }
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
            assert!(contained(root.path(), "escape").is_err());
        }
    }
    #[test]
    fn lists_nested_projects_and_scenes_with_forward_slashes() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("games").join("demo");
        std::fs::create_dir_all(nested.join("scenes").join("levels")).unwrap();
        std::fs::write(
            nested.join("project.godot"),
            "config/name=\"Demo\"\nrun/main_scene=\"res://scenes/levels/main.tscn\"\n",
        )
        .unwrap();
        std::fs::write(nested.join("scenes/levels/main.tscn"), "[gd_scene]\n").unwrap();

        let projects = list_projects(root.path()).unwrap();
        let list = projects["projects"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["id"], "games/demo");

        let scenes = list_scenes(root.path(), "games/demo").unwrap();
        let scene_list = scenes["scenes"].as_array().unwrap();
        assert_eq!(scene_list.len(), 1);
        assert_eq!(scene_list[0]["path"], "res://scenes/levels/main.tscn");
        assert_eq!(scene_list[0]["isMain"], true);
    }
}
