//! Personal uploads build a frozen local snapshot, without local writeback.
use super::*;
use workflow::phase;

impl Router {
    pub(super) async fn push_source(
        &self,
        root: &Path,
        dir: &Path,
        state: &mut State,
    ) -> Result<()> {
        let op = operation_dir(dir, state)?;
        let manifest_path = op.join("manifest.json");
        if manifest_path.exists() {
            let manifest: Value = load(&manifest_path)?;
            if !matches!(manifest["mode"].as_str(), Some("source" | "playable")) {
                return Err(fail("MANIFEST", "上传清单损坏。"));
            }
            return self
                .transfer_manifest(root, dir, state, &op, manifest)
                .await;
        }
        if op.join("frozen-source.json").exists() {
            return self.finish_personal_build(root, dir, state, &op).await;
        }
        ignore::require_upload(root)?;
        if state.scope.is_none() {
            state.build = load::<project::Build>(&root.join(project::CONFIG))
                .ok()
                .filter(|b| project::check_build(b).is_ok())
                .unwrap_or_else(|| State::new(root, state.server.clone()).build);
        }
        if let Some(binding) = &state.binding {
            let game = text(binding, "gameId")?;
            let cloud = self
                .api(&state.server, "GET", &format!("/games/{game}"), None, true)
                .await?;
            if cloud["head"].as_str() != state.head.as_deref() {
                return Err(fail(
                    "SOURCE_CHANGED",
                    "云端版本已变化，本次本地覆盖已取消，请重新检查后确认覆盖。",
                ));
            }
            if cloud["busy"] == true {
                return Err(fail("GAME_BUSY", "云端任务进行中，请稍后重试。"));
            }
        }
        if !self.prepare_scope(root, dir, state).await? {
            phase(dir, state, "scope", "请确认本轮源码同步范围")?;
            return Ok(());
        }
        if state.scope.as_ref().is_some_and(|s| s.head != state.head) {
            return Err(fail(
                "SOURCE_CHANGED",
                "云端版本已变化，本次本地覆盖已取消，请重新检查后确认覆盖。",
            ));
        }
        let rules = state
            .scope
            .as_ref()
            .map(|s| s.rules.clone())
            .unwrap_or_default();
        rules.require_upload()?;
        let local_rules = state
            .scope
            .as_ref()
            .map(|s| s.local.clone())
            .unwrap_or_default();
        if !source_plan::prepare(root, dir, state, &rules)? {
            return Ok(());
        }
        phase(dir, state, "snapshot", "准备源码快照")?;
        let merged = op.join("merged");
        if merged.exists() {
            std::fs::remove_dir_all(&merged).map_err(project::io)?;
        }
        source_plan::snapshot(root, &merged, dir, state, &rules)?;
        if ignore::Rules::read_fixed(root, &state.build, &state.source_paths, &local_rules)?
            != local_rules
        {
            return Err(fail(
                "IGNORE_CHANGED",
                "复制期间排除规则已变化，请取消并重新检查。",
            ));
        }
        rules.write(&merged)?;
        let files =
            project::scan_scoped(&merged, &state.build, false, &state.source_paths, &rules)?;
        if files.is_empty() {
            return Err(fail("SOURCE_EMPTY", "项目没有可上传的源码文件。"));
        }
        save(&op.join("frozen-source.json"), &files)?;
        self.finish_personal_build(root, dir, state, &op).await
    }

    async fn finish_personal_build(
        &self,
        root: &Path,
        dir: &Path,
        state: &mut State,
        op: &Path,
    ) -> Result<()> {
        let files: Vec<project::File> = load(&op.join("frozen-source.json"))?;
        for file in &files {
            let bytes = std::fs::read(project::contained(&op.join("merged"), &file.path)?)
                .map_err(project::io)?;
            if project::digest(&bytes) != file.sha256 || bytes.len() as u64 != file.size {
                return Err(fail(
                    "SNAPSHOT_CHANGED",
                    "冻结源码已变化，请恢复原快照或取消后重新上传。",
                ));
            }
        }
        let playable = self.build_playable(dir, state, op).await?;
        self.check_upload_language(dir, state, op).await?;
        let files: Vec<Value> = files.iter().map(|f| json!({"kind":"source","path":f.path,"sha256":f.sha256,"size":f.size,"mode":f.mode}))
            .chain(playable.iter().map(|f| json!({"kind":"playable","path":f.path,"sha256":f.sha256,"size":f.size,"mode":f.mode}))).collect();
        let mut manifest = json!({"mode":"playable","operationId":state.operation,"expectedHead":state.head,"build":state.build,"presentation":state.presentation.as_ref().map(presentation::Presentation::cloud_value),"files":files});
        if state.publication_choices {
            manifest["cover"] = json!(state.cover);
            manifest["content"] = json!(state.content);
        } else if state.cover.mode != "preserve" {
            return Err(fail(
                "SERVER_UPDATE_REQUIRED",
                "当前云端不支持封面选择，请更新服务端后重试。",
            ));
        }
        if let Some(scope) = &state.scope {
            manifest["sourceIgnore"] = scope.manifest();
        }
        save(&op.join("screenshot-required.json"), &true)?;
        save(&op.join("manifest.json"), &manifest)?;
        self.transfer_manifest(root, dir, state, op, manifest).await
    }

    pub(super) fn finish_push(&self, dir: &Path, state: &mut State) -> Result<()> {
        let receipt = state
            .last_push
            .as_ref()
            .filter(|r| {
                r["jobId"] == json!(state.server_job) && r["operationId"] == json!(state.operation)
            })
            .ok_or_else(|| fail("SOURCE_RECEIPT", "请先查询并确认原源码上传任务。"))?;
        let head = text(receipt, "head")?.to_owned();
        let op = operation_dir(dir, state)?;
        let manifest: Value = load(&op.join("manifest.json"))?;
        let rules = state
            .scope
            .as_ref()
            .map(|s| s.rules.clone())
            .unwrap_or_default();
        let snapshot = op.join("merged");
        let files =
            project::scan_scoped(&snapshot, &state.build, false, &state.source_paths, &rules)?;
        let expected: Vec<&Value> = manifest["files"]
            .as_array()
            .ok_or_else(|| fail("MANIFEST", "源码清单损坏。"))?
            .iter()
            .filter(|f| f["kind"] == "source")
            .collect();
        if manifest["mode"] == "playable" && receipt["versionId"].as_str().is_none_or(str::is_empty)
        {
            return Err(fail(
                "PLAYABLE_RESPONSE",
                "云端已处理源码，但没有返回可试玩版本。这是服务端异常，请检查 Gear Zero 服务后重试查询原任务。",
            ));
        }
        if !matches!(manifest["mode"].as_str(), Some("source" | "playable"))
            || files.len() != expected.len()
            || files.iter().any(|f| {
                !expected.iter().any(|e| {
                    e["path"] == f.path
                        && e["sha256"] == f.sha256
                        && e["mode"] == f.mode
                        && e["size"] == f.size
                })
            })
        {
            return Err(fail(
                "SNAPSHOT_CHANGED",
                "云端已保存源码，但本地快照损坏，请恢复原快照再重试。",
            ));
        }
        state.base_snapshot = Some(workflow::replace_base(
            dir,
            &snapshot,
            &state.build,
            &state.source_paths,
            &rules,
        )?);
        state.head = Some(head.clone());
        state.cloud_head = Some(head);
        state.source_paths = files.into_iter().map(|f| f.path).collect();
        state.server_job = None;
        state.local_apply_status = None;
        state.cover = Default::default();
        state.cloud_merge = None;
        state.error = None;
        phase(
            dir,
            state,
            "ready",
            if manifest["mode"] == "playable" {
                "源码与私有试玩上传成功"
            } else {
                "旧任务源码已同步，尚未构建试玩；请重新构建并上传"
            },
        )
    }
}
