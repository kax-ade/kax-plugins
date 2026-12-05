//! Bootstrap an existing cloud game using the same snapshot/overwrite/writeback as pull.
use super::*;
use std::collections::BTreeSet;

pub(super) fn new_target(workspace: &Path, relative: &str) -> Result<PathBuf> {
    project::safe(relative)?;
    let (parent, name) = relative.rsplit_once('/').unwrap_or((".", relative));
    let target = project::contained(workspace, parent)?.join(name);
    match std::fs::symlink_metadata(&target) {
        Ok(_) => Err(fail(
            "DIRECTORY_EXISTS",
            "目标目录已存在，请换一个新目录名称。",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(target),
        Err(error) => Err(project::io(error)),
    }
}

pub(super) fn require_empty(root: &Path) -> Result<()> {
    let mut entries = std::fs::read_dir(root).map_err(project::io)?;
    if let Some(entry) = entries.next() {
        entry.map_err(project::io)?;
        return Err(fail(
            "DIRECTORY_NOT_EMPTY",
            "此目录不是空目录，请选择空目录或新建子目录。",
        ));
    }
    Ok(())
}

pub(super) fn identifier(value: &str) -> Result<()> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(fail("SOURCE_RESPONSE", "游戏或文件标识无效。"));
    }
    Ok(())
}

pub(super) fn validate_snapshot(snapshot: &Value) -> Result<Vec<project::File>> {
    let files = snapshot["files"]
        .as_array()
        .ok_or_else(|| fail("SOURCE_RESPONSE", "云端源码清单无效。"))?;
    if files.len() > 20000 {
        return Err(fail("SOURCE_LIMIT", "云端文件过多。"));
    }
    let mut total = 0u64;
    let mut paths = BTreeSet::new();
    let mut result = Vec::new();
    for item in files {
        let file: project::File = serde_json::from_value(item.clone())
            .map_err(|_| fail("SOURCE_RESPONSE", "云端文件信息无效。"))?;
        project::safe(&file.path)?;
        identifier(text(item, "fileId")?)?;
        if file.size > project::MAX_FILE || file.size > project::MAX_TOTAL - total {
            return Err(fail("SOURCE_LIMIT", "云端源码超过大小限制。"));
        }
        total += file.size;
        if !matches!(file.mode.as_str(), "100644" | "100755")
            || file.sha256.len() != 64
            || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(fail("SOURCE_RESPONSE", "云端文件摘要或权限无效。"));
        }
        if !paths.insert(file.path.to_lowercase()) {
            return Err(fail(
                "SOURCE_RESPONSE",
                "云端源码存在重复或大小写冲突路径。",
            ));
        }
        result.push(file);
    }
    for path in &paths {
        let mut parent = path.as_str();
        while let Some((ancestor, _)) = parent.rsplit_once('/') {
            if paths.contains(ancestor) {
                return Err(fail("SOURCE_RESPONSE", "云端文件与目录路径冲突。"));
            }
            parent = ancestor;
        }
    }
    Ok(result)
}

impl Router {
    pub(super) async fn start_download(
        &self,
        workspace: &Path,
        server: &str,
        params: &Value,
        generation: u64,
    ) -> Result<Value> {
        if text(params, "server")? != server {
            return Err(fail("ACCOUNT_CHANGED", "环境已变化，请刷新游戏列表。"));
        }
        let existing = params["existing"] == true;
        let root = if existing {
            let root = project::contained(workspace, text(params, "project")?)?;
            if !root.is_dir() {
                return Err(fail("INVALID_PATH", "请选择项目目录。"));
            }
            root
        } else {
            new_target(workspace, text(params, "project")?)?
        };
        let game = text(params, "gameId")?;
        identifier(game)?;
        if let Some(id) = params["helpRequestId"].as_str() {
            identifier(id)?;
        }
        let dir = self.dir(&root, server);
        let lock = self.lock(&dir);
        let _guard = lock.lock().await;
        if self.active(&dir) || (!existing && dir.join("state.json").exists()) {
            return Err(fail(
                "DIRECTORY_EXISTS",
                "该目录有同步记录，请使用新目录或继续原任务。",
            ));
        }
        let root_lock = self.lock(&root);
        let _root_guard = root_lock.try_lock().map_err(|_| {
            fail(
                "TASK_PENDING",
                "该目录有未完成的同步或恢复记录，请先继续或恢复原任务。",
            )
        })?;
        if existing {
            // Sync and Help share this bucket. Match the root against each saved
            // server, including interrupted tasks from a different environment.
            if let Some(bucket) = dir.parent().filter(|path| path.exists()) {
                for entry in std::fs::read_dir(bucket).map_err(project::io)? {
                    let saved = entry.map_err(project::io)?.path();
                    let file = saved.join("state.json");
                    if !file.is_file() {
                        continue;
                    }
                    let value: Value = match super::load(&file) {
                        Ok(value) => value,
                        Err(error) if saved == dir => return Err(error),
                        Err(_) => continue, // An unrelated unreadable record cannot identify this root.
                    };
                    if value["server"]
                        .as_str()
                        .is_none_or(|server| self.dir(&root, server) != saved)
                    {
                        if saved == dir {
                            return Err(fail("STATE_READ", "同步记录无效。"));
                        }
                        continue;
                    }
                    let state: State = serde_json::from_value(value)
                        .map_err(|_| fail("STATE_READ", "同步记录无效。"))?;
                    if state.operation.is_some()
                        && !matches!(state.phase.as_str(), "ready" | "idle")
                        || state.recovery_required
                        || state.operation.is_some()
                            && operation_dir(&saved, &state)?.join("apply.json").exists()
                    {
                        return Err(fail(
                            "TASK_PENDING",
                            "该目录有未完成的同步或恢复记录，请先继续或恢复原任务。",
                        ));
                    }
                    if state.binding.is_some() {
                        return Err(fail(
                            "ALREADY_BOUND",
                            "当前目录已经关联 Gear Zero 游戏，请使用现有同步入口。",
                        ));
                    }
                }
            }
            require_empty(&root)?;
        }
        let _auth = self.0.auth_lock.lock().await;
        let account = self.api(server, "GET", "/me", None, true).await?;
        let account_id = text(&account, "id")?;
        if text(params, "accountId")? != account_id {
            return Err(fail("ACCOUNT_CHANGED", "账号已变化，请刷新游戏列表。"));
        }
        let binding = self
            .api(
                server,
                "GET",
                &assistance::route(params, &format!("/games/{game}")),
                None,
                true,
            )
            .await?;
        if binding["gameId"] != game {
            return Err(fail(
                "SOURCE_RESPONSE",
                "服务器返回了不同的游戏，请刷新后重试。",
            ));
        }
        let title = text(&binding, "title")?.to_owned();
        // Kept in the shape of the rule it enforces -- owner or editor, or a helper on this very
        // help request -- rather than the De Morgan form clippy's `nonminimal_bool` proposes.
        #[allow(clippy::nonminimal_bool)]
        if !matches!(binding["role"].as_str(), Some("owner" | "editor"))
            && !(binding["role"] == "helper"
                && binding["helpRequestId"] == params["helpRequestId"]
                && params["helpRequestId"].is_string())
        {
            return Err(fail("EDITOR_REQUIRED", "需要该游戏的编辑权限。"));
        }
        if binding["busy"] == true {
            return Err(fail("GAME_BUSY", "云端正在构建或导入，请稍后刷新重试。"));
        }
        if binding["hasSource"] != true {
            return Err(fail("SOURCE_EMPTY", "该游戏尚无可下载的源码。"));
        }
        self.check_generation(generation)?;
        // Recheck after network awaits: the chosen parent may have moved or
        // become a symlink while authorization was in flight.
        let checked_root = if existing {
            project::contained(workspace, text(params, "project")?)?
        } else {
            new_target(workspace, text(params, "project")?)?
        };
        if checked_root != root {
            return Err(fail("INVALID_PATH", "目标父目录已变化，请重新选择。"));
        }
        if existing {
            require_empty(&root)?;
        } else {
            std::fs::create_dir(&root).map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    fail("DIRECTORY_EXISTS", "目标目录已存在，请换一个新目录名称。")
                } else {
                    project::io(error)
                }
            })?;
        }
        let mut state = State::new(&root, server.into());
        state.empty_directory_download = existing;
        state.title = title;
        state.presentation = None;
        state.binding = Some(binding);
        state.account_id = Some(account_id.into());
        state.ignore_supported = account["capabilities"]["sourceIgnoreVersion"] == 1;
        state.operation = Some(uuid::Uuid::new_v4().simple().to_string());
        state.action = "download".into();
        state.phase = "downloading".into();
        // No build/output exclusions until the cloud recipe has been read.
        state.build = project::Build {
            kind: "static".into(),
            output_dir: ".".into(),
        };
        save(&dir.join("state.json"), &state)?;
        self.spawn_workflow(root, dir, state, false, generation)
    }

    pub(super) async fn download_source(
        &self,
        dir: &Path,
        state: &mut State,
        game: &str,
        snapshot: &Value,
        cloud: &Path,
    ) -> Result<()> {
        identifier(game)?;
        let files = validate_snapshot(snapshot)?;
        std::fs::create_dir_all(cloud).map_err(project::io)?;
        // Retries rebuild the disposable cloud snapshot, so restart its counters too.
        state.download_progress = Some(progress::FileProgress {
            total_files: files.len() as u64,
            total_bytes: files.iter().map(|file| file.size).sum(),
            ..Default::default()
        });
        state.download_updated_at = Some(progress::now_ms());
        save(&dir.join("state.json"), state)?;
        for (file, item) in files.iter().zip(snapshot["files"].as_array().unwrap()) {
            let id = text(item, "fileId")?;
            let mut data = Vec::new();
            for offset in (0..file.size.max(1)).step_by(4 * 1024 * 1024) {
                let chunk = self
                    .bytes(
                        &state.server,
                        "GET",
                        &assistance::route(
                            state.binding.as_ref().unwrap(),
                            &format!("/games/{game}/files/{id}?offset={offset}"),
                        ),
                        None,
                        false,
                        true,
                    )
                    .await?;
                if chunk.len() as u64 != (file.size - offset).min(4 * 1024 * 1024) {
                    return Err(fail("SOURCE_SIZE", "下载文件大小不符。"));
                }
                state.download_progress.as_mut().unwrap().completed_bytes += chunk.len() as u64;
                state.download_updated_at = Some(progress::now_ms());
                // The last chunk is persisted with the verified file (or the task error).
                if offset + (chunk.len() as u64) < file.size {
                    save(&dir.join("state.json"), state)?;
                }
                data.extend(chunk);
            }
            if project::digest(&data) != file.sha256 {
                return Err(fail("SOURCE_DIGEST", "下载文件摘要校验失败。"));
            }
            let target = cloud.join(&file.path);
            std::fs::create_dir_all(target.parent().unwrap()).map_err(project::io)?;
            // The filesystem also rejects normalization-equivalent names on macOS.
            use std::io::Write;
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
                .map_err(project::io)?;
            output.write_all(&data).map_err(project::io)?;
            project::set_mode(&target, &file.mode)?;
            state.download_progress.as_mut().unwrap().completed_files += 1;
            state.download_updated_at = Some(progress::now_ms());
            save(&dir.join("state.json"), state)?;
        }
        Ok(())
    }
}
