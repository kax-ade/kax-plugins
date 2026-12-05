//! A durable scope decision precedes snapshotting and survives interrupted preparation.
use super::*;
use ignore::Rules;
use std::collections::BTreeSet;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    pub revision: String,
    pub rules: Rules,
    pub local: Rules,
    pub cloud: Rules,
    pub base: Rules,
    pub conflict: bool,
    pub rule_conflicts: Vec<String>,
    pub confirmed: bool,
    pub excluded_paths: Vec<String>,
    pub added_paths: Vec<String>,
    pub head: Option<String>,
}

impl Scope {
    fn upload_blocked(&self, state: &State) -> bool {
        matches!(state.action.as_str(), "upload" | "push") && self.rules.require_upload().is_err()
    }

    pub fn manifest(&self) -> Value {
        json!({"version":1,"gitignores":self.rules.files,"excludedPaths":self.excluded_paths})
    }
}

impl Router {
    pub(super) async fn prepare_scope(
        &self,
        root: &Path,
        dir: &Path,
        state: &mut State,
    ) -> Result<bool> {
        if !state.ignore_supported {
            if !Rules::read_for(root, &state.build, &state.source_paths)?
                .files
                .is_empty()
            {
                return Err(fail(
                    "IGNORE_UPGRADE",
                    "本轮未启用 .gitignore 同步协议。请先确认 Gear Zero 服务已更新，再取消本轮并重新开始同步。",
                ));
            }
            return Ok(true);
        }
        let op = operation_dir(dir, state)?;
        if let Some(mut scope) = state.scope.clone() {
            if Rules::read_fixed(root, &state.build, &state.source_paths, &scope.local)?
                != scope.local
            {
                // A crash can occur after all writes but before the new base is
                // saved. Accept only the complete, already prepared result.
                if scope.confirmed
                    && !scope.conflict
                    && !scope.upload_blocked(state)
                    && op.join("prepared.json").exists()
                    && op.join("merged").is_dir()
                    && project::scan_scoped(
                        root,
                        &state.build,
                        false,
                        &state.source_paths,
                        &scope.rules,
                    )? == project::scan_scoped(
                        &op.join("merged"),
                        &state.build,
                        false,
                        &state.source_paths,
                        &scope.rules,
                    )?
                {
                    return Ok(true);
                }
                return Err(fail(
                    "IGNORE_CHANGED",
                    "同步期间 .gitignore 已变化，请取消本轮并重新检查范围。",
                ));
            }
            let mut metadata = load(&op.join("source-metadata.json"))?;
            self.reentered_cloud_rules(root, dir, state, &mut metadata, &mut scope)
                .await?;
            Self::scope_paths(root, state, &metadata, &mut scope)?;
            let ready = scope.confirmed && !scope.conflict;
            state.scope = Some(scope);
            save(&dir.join("state.json"), state)?;
            return Ok(ready);
        }
        let metadata_path = op.join("source-metadata.json");
        let mut metadata: Value = if metadata_path.exists() {
            load(&metadata_path)?
        } else if let Some(binding) = &state.binding {
            let game = text(binding, "gameId")?.to_owned();
            let source_route = assistance::route(
                binding,
                &format!("/games/{game}/source?scopeVersion=1&metadataOnly=true"),
            );
            let value = self
                .source_api(dir, state, "GET", &source_route, None)
                .await?;
            if value["scopeVersion"] != 1 {
                return Err(fail(
                    "IGNORE_UPGRADE",
                    "Gear Zero 源码接口尚不支持排除规则，请更新服务后重试。",
                ));
            }
            save(&metadata_path, &value)?;
            value
        } else {
            let value = json!({"head":null,"gitignores":{},"paths":[]});
            save(&metadata_path, &value)?;
            value
        };
        let cloud = Rules {
            files: serde_json::from_value(metadata["gitignores"].clone())
                .map_err(|_| fail("SOURCE_RESPONSE", "云端排除规则无效。"))?,
        };
        cloud.validate()?;
        let local = Rules::read_for(root, &state.build, &state.source_paths)?;
        let base = Rules::read(&dir.join(state.base_snapshot.as_deref().unwrap_or("base")))?;
        let (resolved, rule_conflicts) = if state.action == "download" {
            (cloud.clone(), vec![])
        } else {
            ignore::reconcile(&base, &local, &cloud)
        };
        let mut scope = Scope {
            revision: uuid::Uuid::new_v4().simple().to_string(),
            rules: if rule_conflicts.is_empty() {
                resolved.normalized()?
            } else {
                resolved
            },
            local,
            cloud,
            base,
            conflict: !rule_conflicts.is_empty(),
            rule_conflicts,
            confirmed: false,
            excluded_paths: vec![],
            added_paths: vec![],
            head: metadata["head"].as_str().map(str::to_owned),
        };
        self.reentered_rules(root, state, &mut scope)?;
        self.reentered_cloud_rules(root, dir, state, &mut metadata, &mut scope)
            .await?;
        scope.confirmed = !scope.conflict
            && (state.action == "download"
                || (!scope.conflict
                    && scope.rules == scope.base
                    && scope.rules == scope.local
                    && scope.rules == scope.cloud));
        Self::scope_paths(root, state, &metadata, &mut scope)?;
        if matches!(state.action.as_str(), "upload" | "push") && !scope.excluded_paths.is_empty() {
            scope.confirmed = false;
        }
        state.scope = Some(scope);
        save(&dir.join("state.json"), state)?;
        Ok(state
            .scope
            .as_ref()
            .is_some_and(|s| s.confirmed && !s.conflict))
    }

    async fn reentered_cloud_rules(
        &self,
        root: &Path,
        dir: &Path,
        state: &mut State,
        metadata: &mut Value,
        scope: &mut Scope,
    ) -> Result<()> {
        if scope.upload_blocked(state) {
            return Ok(());
        }
        let Some(binding) = &state.binding else {
            return Ok(());
        };
        let source_route = assistance::route(
            binding,
            &format!("/games/{}/source", text(binding, "gameId")?),
        );
        if metadata["paths"]
            .as_array()
            .is_some_and(|paths| paths.len() > 100000)
        {
            return Err(fail(
                "SOURCE_LIMIT",
                "云端目录超过 100000 个路径，请先整理项目。",
            ));
        }
        while !scope.conflict {
            let mut matcher = ignore::Matcher::new(&scope.rules)?;
            let mut candidates = Vec::new();
            for path in metadata["paths"]
                .as_array()
                .ok_or_else(|| fail("SOURCE_RESPONSE", "云端路径清单无效。"))?
            {
                let path = path
                    .as_str()
                    .ok_or_else(|| fail("SOURCE_RESPONSE", "云端路径无效。"))?;
                project::safe(path)?;
                if !ignore::is_rule_file(path) || scope.cloud.files.contains_key(path) {
                    continue;
                }
                if let Some((parent, _)) = path.rsplit_once('/') {
                    if matcher.excludes(parent, true)? {
                        continue;
                    }
                }
                candidates.push(path.to_owned());
            }
            let Some(depth) = candidates.iter().map(|p| p.matches('/').count()).min() else {
                break;
            };
            // Read shallow rules first: they may exclude deeper control files.
            candidates.retain(|p| p.matches('/').count() == depth);
            let requested: BTreeSet<_> = scope
                .cloud
                .files
                .keys()
                .cloned()
                .chain(candidates.iter().cloned())
                .collect();
            let response = self.source_api(dir, state, "POST", &source_route,
                Some(json!({"commitId":scope.head,"sourceIgnore":scope.manifest(),"metadataOnly":true,"rulePaths":requested}))).await?;
            if response["head"].as_str() != scope.head.as_deref() || response["scopeVersion"] != 1 {
                return Err(fail("SOURCE_CHANGED", "云端规则与固定版本不一致。"));
            }
            let cloud = Rules {
                files: serde_json::from_value(response["gitignores"].clone())
                    .map_err(|_| fail("SOURCE_RESPONSE", "云端规则无效。"))?,
            };
            cloud.validate()?;
            if scope
                .cloud
                .files
                .iter()
                .any(|(p, v)| cloud.files.get(p) != Some(v))
                || candidates.iter().any(|p| !cloud.files.contains_key(p))
            {
                return Err(fail(
                    "SOURCE_SCOPE",
                    "云端未返回固定的规则文件，请更新服务后重试。",
                ));
            }
            let new = Rules {
                files: cloud
                    .files
                    .iter()
                    .filter(|(p, _)| !scope.cloud.files.contains_key(*p))
                    .map(|(p, v)| (p.clone(), v.clone()))
                    .collect(),
            };
            let select = |rules: &Rules| Rules {
                files: rules
                    .files
                    .iter()
                    .filter(|(p, _)| new.files.contains_key(*p))
                    .map(|(p, v)| (p.clone(), v.clone()))
                    .collect(),
            };
            let (chosen, conflicts) =
                ignore::reconcile(&select(&scope.base), &select(&scope.local), &new);
            for path in new.files.keys() {
                scope.rules.files.remove(path);
            }
            scope.rules.files.extend(chosen.files);
            scope.rule_conflicts.extend(conflicts);
            scope.conflict = !scope.rule_conflicts.is_empty();
            scope.cloud = cloud;
            scope.confirmed = false;
            scope.revision = uuid::Uuid::new_v4().simple().to_string();
            if !scope.conflict {
                scope.rules = scope.rules.clone().normalized()?;
            }
            self.reentered_rules(root, state, scope)?;
            metadata["gitignores"] = json!(scope.cloud.files);
            save(
                &operation_dir(dir, state)?.join("source-metadata.json"),
                metadata,
            )?;
        }
        Ok(())
    }

    fn reentered_rules(&self, root: &Path, state: &State, scope: &mut Scope) -> Result<()> {
        if scope.conflict || scope.upload_blocked(state) {
            return Ok(());
        }
        let visible = Rules::read_guided(root, &state.build, &state.source_paths, &scope.rules)?;
        for (path, content) in visible.files {
            if scope.local.files.contains_key(&path) {
                continue;
            }
            // Previously ignored local rule files are real merge inputs too.
            // Never silently replace them with a newly visible cloud control file.
            match scope.rules.files.get(&path) {
                Some(chosen) if chosen != &content => scope.rule_conflicts.push(path.clone()),
                None => {
                    scope.rules.files.insert(path.clone(), content.clone());
                }
                _ => {}
            }
            scope.local.files.insert(path, content);
        }
        scope.local.validate()?;
        scope.conflict = !scope.rule_conflicts.is_empty();
        if !scope.conflict {
            scope.rules = scope.rules.clone().normalized()?;
        }
        Ok(())
    }

    fn scope_paths(root: &Path, state: &State, metadata: &Value, scope: &mut Scope) -> Result<()> {
        if scope.conflict {
            return Ok(());
        }
        if scope.upload_blocked(state) {
            scope.confirmed = false;
            scope.excluded_paths.clear();
            scope.added_paths.clear();
            return Ok(());
        }
        let mut current = ignore::Matcher::new(&scope.rules)?;
        let cloud_paths: Vec<String> = serde_json::from_value(metadata["paths"].clone())
            .map_err(|_| fail("SOURCE_RESPONSE", "云端路径清单无效。"))?;
        if cloud_paths.len() > 100000 {
            return Err(fail(
                "SOURCE_LIMIT",
                "云端目录超过 100000 个路径，请先整理项目。",
            ));
        }
        for path in &cloud_paths {
            project::safe(path)?;
        }
        scope.excluded_paths.clear();
        for path in &cloud_paths {
            if current.excludes(path, false)? {
                scope.excluded_paths.push(path.clone());
            }
        }
        let mut previous = ignore::Matcher::new(&scope.base)?;
        scope.added_paths.clear();
        // Scope compares paths only. Reading/hashing here would reject large
        // references before the source planner can offer an explicit selection.
        let held = state
            .source_paths
            .iter()
            .cloned()
            .chain(cloud_paths.iter().cloned())
            .collect();
        for path in project::inventory_scoped(root, &state.build, &held, &scope.rules)?
            .into_iter()
            .map(|f| f.path)
            .chain(cloud_paths)
        {
            if previous.excludes(&path, false)? && !current.excludes(&path, false)? {
                scope.added_paths.push(path);
            }
        }
        scope.added_paths.sort();
        scope.added_paths.dedup();
        Ok(())
    }

    pub(super) async fn confirm_scope(
        &self,
        root: &Path,
        dir: &Path,
        state: &mut State,
        params: &Value,
    ) -> Result<Value> {
        let mut scope = pending_scope(state, params)?;
        if Rules::read_fixed(root, &state.build, &state.source_paths, &scope.local)? != scope.local
        {
            return Err(fail("IGNORE_CHANGED", "本地规则已变化，请取消并重新检查。"));
        }
        if !params["choice"].is_null() {
            let path = text(params, "path")?;
            if !scope.rules.files.contains_key(path)
                && !scope.local.files.contains_key(path)
                && !scope.cloud.files.contains_key(path)
                && !scope.base.files.contains_key(path)
            {
                return Err(fail(
                    "IGNORE_CHOICE",
                    "请选择本轮已检查的 .gitignore 文件。",
                ));
            }
            let content = match text(params, "choice")? {
                "local" => scope.local.files.get(path).cloned(),
                "cloud" => scope.cloud.files.get(path).cloned(),
                "manual" => Some(
                    params["content"]
                        .as_str()
                        .ok_or_else(|| fail("IGNORE_INVALID", "请输入规则内容。"))?
                        .to_owned(),
                ),
                _ => return Err(fail("IGNORE_CHOICE", "请选择本地、云端或编辑后的规则。")),
            };
            if let Some(content) = content {
                scope.rules.files.insert(path.into(), content);
            } else {
                scope.rules.files.remove(path);
            }
            scope.rules.validate()?;
            scope.rule_conflicts.retain(|p| p != path);
            scope.conflict = !scope.rule_conflicts.is_empty();
            if !scope.conflict {
                scope.rules = scope.rules.normalized()?;
            }
            self.reentered_rules(root, state, &mut scope)?;
            scope.revision = uuid::Uuid::new_v4().simple().to_string();
            let mut metadata = load(&operation_dir(dir, state)?.join("source-metadata.json"))?;
            self.reentered_cloud_rules(root, dir, state, &mut metadata, &mut scope)
                .await?;
            Self::scope_paths(root, state, &metadata, &mut scope)?;
            // Rule selection only prepares a review. Confirmation is a separate click.
        } else {
            if scope.conflict {
                return Err(fail("IGNORE_CHOICE", "请先解决规则冲突，再确认范围。"));
            }
            if matches!(state.action.as_str(), "upload" | "push") {
                scope.rules.require_upload()?;
            }
            scope.confirmed = true;
        }
        state.scope = Some(scope);
        save(&dir.join("state.json"), state)?;
        Ok(json!({"state":state}))
    }
}

pub(super) fn pending_scope(state: &State, params: &Value) -> Result<Scope> {
    let scope = state
        .scope
        .clone()
        .ok_or_else(|| fail("SCOPE_MISSING", "请先开始同步以检查范围。"))?;
    if state.phase != "scope" || scope.confirmed {
        return Err(fail("SCOPE_FINISHED", "当前没有待确认的范围。"));
    }
    if params["revision"].as_str() != Some(&scope.revision) {
        return Err(fail(
            "SCOPE_CHANGED",
            "同步范围已变化，请查看最新清单再确认。",
        ));
    }
    Ok(scope)
}

#[cfg(test)]
mod planner_tests {
    use super::*;
    #[test]
    fn scope_reaches_review_without_reading_oversized_references() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("references/chat")).unwrap();
        std::fs::File::create(root.path().join("references/chat/large.png"))
            .unwrap()
            .set_len(project::MAX_FILE + 1)
            .unwrap();
        let mut state = State::new(root.path(), "https://example.invalid".into());
        state.action = "push".into();
        let empty = Rules::default();
        let mut scope = Scope {
            revision: "test".into(),
            rules: empty.clone(),
            local: empty.clone(),
            cloud: empty,
            base: Rules {
                files: BTreeMap::from([(".gitignore".into(), "references/\n".into())]),
            },
            conflict: false,
            rule_conflicts: vec![],
            confirmed: false,
            excluded_paths: vec![],
            added_paths: vec![],
            head: None,
        };
        Router::scope_paths(root.path(), &state, &json!({"paths":[]}), &mut scope).unwrap();
        assert_eq!(scope.added_paths, vec!["references/chat/large.png"]);
        let plan = source_plan::inspect(root.path(), &state, &scope.rules).unwrap();
        assert_eq!(plan.held_back[0].path, "references/chat/large.png");
        assert!(plan.over.is_none());
    }
}
