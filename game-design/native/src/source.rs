use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct File {
    pub path: String,
    pub hash: String,
    pub size: u64,
    pub modified: u128,
}
#[derive(Clone)]
pub(super) struct Source {
    pub root: PathBuf,
    pub web: String,
    pub files: Vec<File>,
    pub info: Value,
    pub values: Value,
    pub values_path: String,
}
fn plain(value: &Value) -> bool {
    value.is_object()
}
fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .enumerate()
            .all(|(i, c)| c.is_ascii_alphanumeric() || i > 0 && matches!(c, b'_' | b'-'))
}
pub(super) fn relative(value: &str, empty: bool) -> Result<()> {
    if empty && value.is_empty() {
        return Ok(());
    }
    if value.len() > 512
        || value.contains(['\\', ':'])
        || value.chars().any(char::is_control)
        || value
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == ".." || excluded(p))
    {
        return Err(error("Choose a regular relative game/build path."));
    }
    Ok(())
}
fn excluded(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".git"
            | ".cadre"
            | ".gear-zero"
            | "node_modules"
            | "target"
            | ".godot"
            | ".ssh"
            | ".aws"
            | ".gnupg"
            | ".ds_store"
            | ".npmrc"
            | ".pypirc"
            | ".netrc"
            | ".gitmodules"
            | "id_rsa"
            | "id_ed25519"
    ) || name == ".env"
        || name.starts_with(".env.")
        || [".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}
pub(super) fn contained(root: &Path, path: &str) -> Result<PathBuf> {
    relative(path, true)?;
    let mut next = root.canonicalize().map_err(io)?;
    for part in path.split('/').filter(|s| !s.is_empty()) {
        next.push(part);
        if std::fs::symlink_metadata(&next)
            .map_err(io)?
            .file_type()
            .is_symlink()
        {
            return Err(error("Linked paths cannot be filmed."));
        }
    }
    Ok(next)
}
fn read_regular_no_follow(path: &Path, limit: u64, limit_err: &str) -> Result<Vec<u8>> {
    use std::io::Read;
    #[cfg(windows)]
    let file = {
        let parent = path
            .parent()
            .ok_or_else(|| error("Invalid game file path."))?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| error("Invalid game file name."))?;
        cadre_daemon_support::win_fs::open_private_file(parent, name, false).map_err(io)?
    };
    #[cfg(not(windows))]
    let file = {
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW);
        }
        opts.open(path).map_err(io)?
    };
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() || meta.len() > limit {
        return Err(error(limit_err));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() as u64 > limit {
        return Err(error(limit_err));
    }
    Ok(bytes)
}
fn json(root: &Path, path: &str, optional: bool) -> Result<(Value, Option<String>)> {
    // Missing optional files are distinct from unreadable/linked files.
    let path = match contained(root, path) {
        Ok(p) => p,
        Err(_e)
            if optional
                && std::fs::symlink_metadata(root.join(path))
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok((json!({}), None))
        }
        Err(e) => return Err(e),
    };
    let bytes = read_regular_no_follow(
        &path,
        256 * 1024,
        "Game metadata exceeds its regular-file limit.",
    )?;
    let data = serde_json::from_slice(&bytes).map_err(io)?;
    Ok((data, Some(hash(&bytes))))
}
type ThingRows = Vec<(String, Value)>;
fn things(root: &Path) -> Result<(String, ThingRows)> {
    let paths = ["data/things.json", "public/data/things.json"]
        .into_iter()
        .filter(|p| root.join(p).exists())
        .collect::<Vec<_>>();
    if paths.len() != 1 {
        return Err(error(
            "Use exactly one data/things.json or public/data/things.json.",
        ));
    }
    let (raw, _) = json(root, paths[0], false)?;
    let rows = if let Some(rows) = raw
        .as_array()
        .or_else(|| raw.get("things").and_then(Value::as_array))
    {
        rows.iter()
            .map(|row| Ok((text(row, "id")?.to_owned(), row.clone())))
            .collect::<Result<Vec<_>>>()?
    } else if let Some(rows) = raw.as_object() {
        rows.iter()
            .map(|(key, row)| {
                if row.get("id").is_some_and(|v| v.as_str() != Some(key)) {
                    return Err(error("Thing key and embedded ID conflict."));
                }
                Ok((key.clone(), row.clone()))
            })
            .collect::<Result<Vec<_>>>()?
    } else {
        return Err(error("Unsupported things file."));
    };
    let mut seen = std::collections::BTreeSet::new();
    if rows.len() > 128
        || rows
            .iter()
            .any(|(key, row)| !identifier(key) || !plain(row) || !seen.insert(key.clone()))
    {
        return Err(error("Things need at most 128 unique stable IDs."));
    }
    Ok((paths[0].into(), rows))
}
fn moves(row: &Value) -> Result<Vec<Value>> {
    let entries = if let Some(values) = row["moves"].as_object() {
        values
            .iter()
            .map(|(name, v)| (name.clone(), v.clone()))
            .collect::<Vec<_>>()
    } else if let Some(values) = row["moves"].as_array() {
        values
            .iter()
            .map(|v| (v["name"].as_str().unwrap_or("").to_owned(), v.clone()))
            .collect()
    } else {
        vec![]
    };
    if entries.len() > 48 {
        return Err(error("At most 48 declared moves can be filmed."));
    }
    let mut out = vec![];
    let mut seen = std::collections::BTreeSet::new();
    for (label, v) in entries {
        let start = v
            .as_str()
            .or_else(|| v["start"].as_str())
            .unwrap_or("")
            .trim();
        if start.is_empty() || start.len() > 200 || !seen.insert(start.to_owned()) {
            continue;
        }
        let crop = v
            .get("box")
            .cloned()
            .unwrap_or(json!({"left":0,"top":0,"width":1,"height":1}));
        let nums = ["left", "top", "width", "height"].map(|k| crop[k].as_f64());
        let [Some(x), Some(y), Some(w), Some(h)] = nums else {
            return Err(error("Move crop needs normalized left/top/width/height."));
        };
        if ![x, y, w, h].iter().all(|v| v.is_finite())
            || x < 0.0
            || y < 0.0
            || w <= 0.0
            || h <= 0.0
            || x + w > 1.0
            || y + h > 1.0
            || w < 0.05
            || h < 0.05
        {
            return Err(error(
                "Move crop must stay inside the frame and cover at least 5% per side.",
            ));
        }
        let group = v["values"]
            .as_str()
            .filter(|s| identifier(s))
            .map(str::to_owned);
        out.push(json!({"name":if label.is_empty(){start}else{label.as_str()},"start":start,"box":crop,"values":group}));
    }
    Ok(out)
}
pub(super) fn list(workspace: &str, p: &Value, owner: bool) -> Result<Value> {
    let root = contained(Path::new(workspace), p["game"].as_str().unwrap_or(""))?;
    let (manifest, _) = json(&root, ".cadre-game.json", false)?;
    let (_, rows) = things(&root)?;
    let mut result = vec![];
    for (id, row) in rows {
        let moves = moves(&row)?;
        if !moves.is_empty() {
            result
                .push(json!({"thing":id,"name":row["name"].as_str().unwrap_or(&id),"moveCount":moves.len()}));
        }
    }
    let result = json!({"gameId":text(&manifest,"id")?,"things":result,"canCapture":owner&&cfg!(any(target_os="macos",windows)),"captureUnavailable":if cfg!(any(target_os="macos",windows)){None}else{Some("Native move capture currently requires a macOS or Windows daemon.")}});
    if serde_json::to_vec(&result).map_err(io)?.len() > 48 * 1024 {
        return Err(error("Move catalogue exceeds its 48 KiB reply ceiling."));
    }
    Ok(result)
}
fn web_root(root: &Path, p: &Value) -> Result<String> {
    let selected = p["web"].as_str().filter(|s| !s.is_empty());
    let web =
        if let Some(selected) = selected {
            selected.to_owned()
        } else {
            let (config, _) = json(root, "gear-zero.build.json", true)?;
            match config["outputDir"].as_str() {
                Some(".") => String::new(),
                Some(s) => s.into(),
                None if root.join("index.html").is_file() => String::new(),
                None if root.join("public/index.html").is_file() => "public".into(),
                None => return Err(error(
                    "Build/export a local Web game and choose its folder containing index.html.",
                )),
            }
        };
    if !contained(root, &web)?.join("index.html").is_file() {
        return Err(error(
            "The existing Web build needs index.html. Build/export it before filming.",
        ));
    }
    Ok(web)
}
fn walk(
    root: &Path,
    prefix: &str,
    files: &mut Vec<File>,
    total: &mut u64,
    hashes: bool,
) -> Result<()> {
    if prefix.split('/').count() > 24 {
        return Err(error("Game tree exceeds the depth limit."));
    }
    let mut entries = std::fs::read_dir(root.join(prefix))
        .map_err(io)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(io)?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| error("Non-UTF8 game paths cannot be filmed."))?;
        if excluded(&name) {
            continue;
        }
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        relative(&path, false)?;
        let meta = std::fs::symlink_metadata(entry.path()).map_err(io)?;
        if meta.file_type().is_symlink() {
            return Err(error(
                "Game snapshot contains a linked path. Use regular exported files.",
            ));
        }
        if meta.is_dir() {
            walk(root, &path, files, total, hashes)?;
        } else if meta.is_file() {
            *total += meta.len();
            if files.len() >= 4096 || meta.len() > 64 * 1024 * 1024 || *total > 128 * 1024 * 1024 {
                return Err(error(
                    "Film snapshot exceeds 4096 files / 64 MiB per file / 128 MiB total.",
                ));
            }
            files.push(File {
                path,
                hash: if hashes {
                    hash(&read_regular_no_follow(
                        &entry.path(),
                        64 * 1024 * 1024,
                        "Film snapshot exceeds 4096 files / 64 MiB per file / 128 MiB total.",
                    )?)
                } else {
                    String::new()
                },
                size: meta.len(),
                modified: meta
                    .modified()
                    .map_err(io)?
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(io)?
                    .as_nanos(),
            });
        } else {
            return Err(error("Game snapshot contains a special file."));
        }
    }
    Ok(())
}
pub(super) fn inspect(workspace: &str, p: &Value) -> Result<Source> {
    let game = p["game"].as_str().unwrap_or("");
    relative(game, true)?;
    let root = contained(Path::new(workspace), game)?;
    let (manifest, manifest_version) = json(&root, ".cadre-game.json", false)?;
    if manifest["version"] != 1 || manifest["id"] != p["expectedGameId"] {
        return Err(error("The game identity changed. Reload explicitly."));
    }
    let (things_path, rows) = things(&root)?;
    let thing = text(p, "thing")?;
    let (_, row) = rows
        .iter()
        .find(|(id, _)| id == thing)
        .ok_or_else(|| error("This thing disappeared."))?;
    let moves = moves(row)?;
    if moves.is_empty() {
        return Err(error("This thing declares no named moves."));
    }
    let data = things_path.rsplit_once('/').unwrap().0;
    let values_path = format!("{data}/values.json");
    let (values, values_version) = json(&root, &values_path, true)?;
    let (_, things_version) = json(&root, &things_path, false)?;
    let mut slots = BTreeMap::new();
    for m in &moves {
        let Some(group) = m["values"].as_str() else {
            continue;
        };
        let values = &values[group];
        let entries = values.get("values").unwrap_or(values);
        if let Some(entries) = entries.as_object() {
            for (key, v) in entries {
                if !identifier(key) {
                    continue;
                }
                let Some(value) = v.get("value").unwrap_or(v).as_f64() else {
                    continue;
                };
                let min = v["min"].as_f64().unwrap_or(-10.0);
                let max = v["max"].as_f64().unwrap_or(10.0);
                if ![value, min, max]
                    .iter()
                    .all(|v| v.is_finite() && v.abs() <= 1000.0)
                    || min > value
                    || value > max
                {
                    return Err(error(
                        "Declared move values must be finite within ±1000 and inside their range.",
                    ));
                }
                slots.insert(format!("{group}.{key}"),json!({"group":group,"key":key,"name":v["name"].as_str().unwrap_or(key),"value":value,"min":min,"max":max,"step":v["step"].as_f64().filter(|v|v.is_finite()&&*v>0.0).unwrap_or(0.01)}));
            }
        }
    }
    if slots.len() > 128 {
        return Err(error("At most 128 declared move values can be inspected."));
    }
    let web = web_root(&root, p)?;
    let mut files = vec![];
    walk(&root, "", &mut files, &mut 0, true)?;
    let token =
        hash(&serde_json::to_vec(&json!({"files":files,"web":web,"thing":thing})).map_err(io)?);
    let info = json!({"gameId":manifest["id"],"thing":thing,"name":row["name"].as_str().unwrap_or(thing),"moves":moves,"slots":slots,"final":row["final"]==true||row["state"]=="final","token":token,"web":web,"manifestVersion":manifest_version,"thingsVersion":things_version,"valuesVersion":values_version,"valuesPath":values_path});
    if serde_json::to_vec(&info).map_err(io)?.len() > 48 * 1024 {
        return Err(error("Move metadata exceeds its 48 KiB reply ceiling."));
    }
    Ok(Source {
        root,
        web,
        files,
        info,
        values,
        values_path,
    })
}
impl Source {
    pub fn current(&self) -> Result<()> {
        let mut files = vec![];
        walk(&self.root, "", &mut files, &mut 0, false)?;
        if files.len() != self.files.len()
            || files
                .iter()
                .zip(&self.files)
                .any(|(a, b)| a.path != b.path || a.size != b.size || a.modified != b.modified)
        {
            return Err(error(
                "Game files changed. Keep your note, reload and refilm explicitly.",
            ));
        }
        Ok(())
    }
    pub fn changes(&self, p: &Value) -> Result<Value> {
        let changes = p.get("changes").cloned().unwrap_or(json!({}));
        let Some(entries) = changes.as_object() else {
            return Err(error("Invalid local preview values."));
        };
        if entries.len() > 24 {
            return Err(error("Preview at most 24 move values."));
        }
        for (key, value) in entries {
            let s = &self.info["slots"][key];
            let Some(v) = value.as_f64() else {
                return Err(error("Preview values must be numbers."));
            };
            if !v.is_finite()
                || s.is_null()
                || v < s["min"].as_f64().unwrap()
                || v > s["max"].as_f64().unwrap()
            {
                return Err(error("Preview value is outside its declared range."));
            }
        }
        Ok(changes)
    }
    pub fn freeze(&self, dest: &Path, changes: &Value) -> Result<()> {
        self.current()?;
        for file in &self.files {
            let relative = if self.web.is_empty() {
                Some(file.path.as_str())
            } else {
                file.path.strip_prefix(&format!("{}/", self.web))
            };
            let Some(relative) = relative else { continue };
            let bytes = read_regular_no_follow(
                &contained(&self.root, &file.path)?,
                64 * 1024 * 1024,
                "Film snapshot exceeds 4096 files / 64 MiB per file / 128 MiB total.",
            )?;
            if hash(&bytes) != file.hash {
                return Err(error("Game files changed while freezing the Web build."));
            }
            let target = dest.join(relative);
            std::fs::create_dir_all(target.parent().unwrap()).map_err(io)?;
            std::fs::write(target, bytes).map_err(io)?;
        }
        if self.root.join(&self.values_path).is_file() {
            let mut values = self.values.clone();
            for (key, v) in changes.as_object().unwrap() {
                let slot = &self.info["slots"][key];
                let group = slot["group"].as_str().unwrap();
                let key = slot["key"].as_str().unwrap();
                let values = &mut values[group];
                let entries = if values.get("values").is_some_and(Value::is_object) {
                    &mut values["values"]
                } else {
                    values
                };
                if entries[key].is_object() {
                    entries[key]["value"] = v.clone();
                } else {
                    entries[key] = v.clone();
                }
            }
            let target = dest.join(if self.web.is_empty() {
                self.values_path.as_str()
            } else {
                self.values_path
                    .strip_prefix(&format!("{}/", self.web))
                    .unwrap_or("data/values.json")
            });
            std::fs::create_dir_all(target.parent().unwrap()).map_err(io)?;
            std::fs::write(target, serde_json::to_vec(&values).map_err(io)?).map_err(io)?;
        }
        self.current()
    }
}
