//! Reviewed local three-way updates; this module never uploads or publishes.
mod files;
#[cfg(test)]
mod tests;
mod values;
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub operation_id: String,
    pub revision: String,
    pub base: String,
    pub head: String,
    pub phase: String,
    pub changes: project::LocalChanges,
}

#[derive(Clone, Serialize, Deserialize)]
struct Basis {
    head: Option<String>,
    base_snapshot: Option<String>,
    build: project::Build,
    source_paths: BTreeSet<String>,
}
impl Basis {
    fn of(state: &State) -> Self {
        Self {
            head: state.head.clone(),
            base_snapshot: state.base_snapshot.clone(),
            build: state.build.clone(),
            source_paths: state.source_paths.clone(),
        }
    }
    fn restore(&self, state: &mut State, observed_cloud_head: Option<&str>) {
        state.head = self.head.clone();
        if let Some(cloud_head) = observed_cloud_head {
            state.cloud_head = Some(cloud_head.to_owned());
        } else if state.cloud_head.is_none() {
            state.cloud_head = self.head.clone();
        }
        state.base_snapshot = self.base_snapshot.clone();
        state.build = self.build.clone();
        state.source_paths = self.source_paths.clone();
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    review: Review,
    before: Basis,
    after: Option<Basis>,
    managed_paths: BTreeSet<String>,
    binding: Value,
    account_id: String,
    credential: String,
    rules: ignore::Rules,
    local_rules: ignore::Rules,
    local_files: Vec<project::File>,
    cloud_files: Vec<project::File>,
    result_files: Vec<project::File>,
}

fn record_path(op: &Path) -> PathBuf {
    op.join("cloud-merge.json")
}
fn persist(op: &Path, record: &Record) -> Result<()> {
    let file = record_path(op);
    save(&file, record)?;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(file)
        .and_then(|file| file.sync_all())
        .map_err(project::io)?;
    #[cfg(unix)]
    std::fs::File::open(op)
        .and_then(|file| file.sync_all())
        .map_err(project::io)?;
    Ok(())
}
fn changes(before: &[project::File], after: &[project::File]) -> project::LocalChanges {
    let mut result = project::LocalChanges::default();
    let old: BTreeMap<_, _> = before.iter().map(|file| (&file.path, file)).collect();
    let new: BTreeSet<_> = after.iter().map(|file| &file.path).collect();
    for file in after {
        match old.get(&file.path) {
            None => result.added.push(file.path.clone()),
            Some(old) if *old != file => result.modified.push(file.path.clone()),
            _ => {}
        }
    }
    result.deleted = before
        .iter()
        .filter(|old| !new.contains(&old.path))
        .map(|file| file.path.clone())
        .collect();
    result
}
fn commit(value: &str) -> Result<()> {
    if !matches!(value.len(), 40 | 64) || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(fail(
            "MERGE_BASE",
            "A pinned source version is required before merging.",
        ));
    }
    Ok(())
}

pub(super) fn snapshot_path(op: &Path, name: &str, path: &str) -> PathBuf {
    if let Ok(record) = load::<Record>(&record_path(op)) {
        let files = match name {
            "local" => &record.local_files,
            "cloud" => &record.cloud_files,
            _ => &record.result_files,
        };
        if let Some(file) = files
            .iter()
            .find(|file| file.path.to_lowercase() == path.to_lowercase())
        {
            return op.join(name).join(&file.path);
        }
    }
    op.join(name).join(path)
}

/// A conflict label may differ in letter case from the chosen snapshot's path.
pub(super) fn choose(dir: &Path, state: &State, path: &str, choice: &str) -> Result<()> {
    let op = operation_dir(dir, state)?;
    let record: Record = load(&record_path(&op))?;
    let folded = path.to_lowercase();
    let matches = |name: &str| {
        let name = name.to_lowercase();
        name == folded || name.starts_with(&format!("{folded}/"))
    };
    let merged = op.join("merged");
    let current = project::scan_scoped_strict(
        &merged,
        &record.before.build,
        false,
        &record.managed_paths,
        &record.rules,
    )?;
    if let Some(file) = current.iter().find(|file| matches(&file.path)) {
        let literal = file
            .path
            .split('/')
            .take(path.split('/').count())
            .collect::<Vec<_>>()
            .join("/");
        project::remove_merged_path(&merged, &literal)?;
    }
    let source = op.join(choice);
    let files = project::scan_scoped_strict(
        &source,
        &record.before.build,
        false,
        &record.managed_paths,
        &record.rules,
    )?
    .into_iter()
    .filter(|file| matches(&file.path) && !ignore::is_rule_file(&file.path))
    .collect::<Vec<_>>();
    project::copy_snapshot(&source, &merged, &files)?;
    record.rules.write(&merged)
}

pub(super) fn refresh(dir: &Path, state: &mut State) -> Result<()> {
    if state.action != "merge" {
        return Ok(());
    }
    let op = operation_dir(dir, state)?;
    if !record_path(&op).exists() {
        return Ok(());
    }
    let mut record: Record = load(&record_path(&op))?;
    if record.review.phase != "review" {
        return Err(fail(
            "MERGE_FINISHED",
            "This merge is no longer being reviewed.",
        ));
    }
    for path in record.local_rules.files.keys().chain(
        record
            .cloud_files
            .iter()
            .filter(|file| ignore::is_rule_file(&file.path))
            .map(|file| &file.path),
    ) {
        if !record.rules.files.contains_key(path) && op.join("merged").join(path).is_file() {
            std::fs::remove_file(op.join("merged").join(path)).map_err(project::io)?;
        }
    }
    record.rules.write(&op.join("merged"))?;
    record.result_files = project::scan_scoped_strict(
        &op.join("merged"),
        &record.before.build,
        false,
        &record.managed_paths,
        &record.rules,
    )?;
    record.review.changes = changes(&record.local_files, &record.result_files);
    record.review.revision = uuid::Uuid::new_v4().simple().to_string();
    persist(&op, &record)?;
    state.cloud_merge = Some(record.review);
    state.phase = if state.conflicts.is_empty() {
        "merge-review"
    } else {
        "conflicts"
    }
    .into();
    save(&dir.join("state.json"), state)
}

/// A write intent survives both a partial file journal and the final metadata save.
pub(super) fn pending(dir: &Path, state: &State) -> bool {
    let Some(summary) = &state.cloud_merge else {
        return false;
    };
    let path = record_path(&dir.join(&summary.operation_id));
    match load::<Record>(&path) {
        Ok(record) => {
            matches!(record.review.phase.as_str(), "applying" | "undoing")
                || record.review.phase != summary.phase
        }
        // Fail closed when the merge record is present on disk (or a partial journal exists)
        // so recovery never falls back to the non-merge local snapshot during an interrupted Undo.
        Err(_) => path.exists() || dir.join(&summary.operation_id).join("apply.json").exists(),
    }
}

pub(super) fn recover(root: &Path, dir: &Path, state: &mut State) -> Result<bool> {
    if !pending(dir, state) {
        return Ok(false);
    }
    let Some(summary) = &state.cloud_merge else {
        return Ok(false);
    };
    let op = dir.join(&summary.operation_id);
    let mut record: Record = match load(&record_path(&op)) {
        Ok(record) => record,
        Err(_) => {
            return Err(fail(
                "STATE_READ",
                "The cloud merge record could not be read. Retained snapshots are preserved; no files were overwritten.",
            ));
        }
    };
    if !matches!(
        record.review.phase.as_str(),
        "applying" | "undoing" | "applied" | "undone"
    ) {
        return Ok(false);
    }
    let undo = matches!(record.review.phase.as_str(), "undoing" | "undone");
    let had_journal = op.join("apply.json").exists();
    if had_journal {
        project::recover(root, &op.join(if undo { "merged" } else { "local" }), &op)?;
        record.review.phase = if undo { "applied" } else { "review" }.into();
    } else if matches!(record.review.phase.as_str(), "applying" | "undoing") {
        let current = project::scan_scoped_strict(
            root,
            &record.before.build,
            false,
            &record.managed_paths,
            &record.rules,
        )?;
        let (before, after) = if undo {
            (&record.result_files, &record.local_files)
        } else {
            (&record.local_files, &record.result_files)
        };
        record.review.phase = if current == *after {
            if undo { "undone" } else { "applied" }
        } else if current == *before {
            if undo { "applied" } else { "review" }
        } else {
            return Err(fail("LOCAL_CHANGED", "The interrupted merge has later local edits. Retained snapshots are available; no files were overwritten."));
        }.into();
    }
    match record.review.phase.as_str() {
        "applied" => record
            .after
            .as_ref()
            .ok_or_else(|| fail("STATE_READ", "Missing merge completion record."))?
            .restore(state, Some(&record.review.head)),
        "review" | "undone" => record.before.restore(state, Some(&record.review.head)),
        _ => unreachable!(),
    }
    persist(&op, &record)?;
    state.cloud_merge = Some(record.review);
    state.phase = if state.cloud_merge.as_ref().unwrap().phase == "review" {
        "merge-review"
    } else {
        "ready"
    }
    .into();
    state.recovery_required = false;
    state.error = None;
    save(&dir.join("state.json"), state)?;
    Ok(true)
}

impl Router {
    async fn merge_permission(&self, state: &State) -> Result<Value> {
        let binding = state
            .binding
            .as_ref()
            .ok_or_else(|| fail("MERGE_BASE", "Download or upload a game before merging."))?;
        let game = text(binding, "gameId")?;
        download::identifier(game)?;
        if binding["helpRequestId"].is_string() || self.0.plugin_id != PLUGIN_ID {
            return Err(fail(
                "MERGE_SCOPE",
                "Cloud merge is available in private Sync projects.",
            ));
        }
        let cloud = self
            .api(&state.server, "GET", &format!("/games/{game}"), None, true)
            .await?;
        if !matches!(cloud["role"].as_str(), Some("owner" | "editor")) || cloud["gameId"] != game {
            return Err(fail(
                "EDITOR_REQUIRED",
                "Current game editing permission is required.",
            ));
        }
        if cloud["busy"] == true {
            return Err(fail(
                "GAME_BUSY",
                "Wait until the cloud operation finishes.",
            ));
        }
        Ok(cloud)
    }

    fn merge_credential(&self, state: &State) -> Result<String> {
        self.secret(&state.server, "token")
            .map(|token| project::digest(token.as_bytes()))
            .ok_or_else(|| fail("AUTH_REQUIRED", "Connect your Gear Zero account first."))
    }

    pub(super) async fn prepare_cloud_merge(
        &self,
        root: &Path,
        dir: &Path,
        state: &mut State,
        resume: bool,
    ) -> Result<()> {
        let op = operation_dir(dir, state)?;
        std::fs::create_dir_all(&op).map_err(project::io)?;
        if op.join("apply.json").exists() {
            return Err(fail(
                "RECOVERY_REQUIRED",
                "Recover the interrupted local write first.",
            ));
        }
        if resume && record_path(&op).exists() {
            let record: Record = load(&record_path(&op))?;
            if record.review.phase != "review" {
                return Err(fail(
                    "RECOVERY_REQUIRED",
                    "Recover or finish the retained merge before resuming.",
                ));
            }
            state.cloud_merge = Some(record.review.clone());
            state.phase = if state.conflicts.is_empty() {
                "merge-review"
            } else {
                "conflicts"
            }
            .into();
            return save(&dir.join("state.json"), state);
        }
        let base = state.head.clone().ok_or_else(|| {
            fail(
                "MERGE_BASE",
                "The folder has no known source base. Download the game first.",
            )
        })?;
        commit(&base)?;
        let before = Basis::of(state);
        self.merge_permission(state).await?;
        if !state.ignore_supported {
            return Err(fail(
                "IGNORE_UPGRADE",
                "Update the source service before using cloud merge.",
            ));
        }
        if !self.prepare_scope(root, dir, state).await? {
            return workflow::phase(
                dir,
                state,
                "scope",
                "Review the source exclusion rules before merging.",
            );
        }
        let scope = state
            .scope
            .clone()
            .ok_or_else(|| fail("MERGE_SCOPE", "Review the source scope first."))?;
        let head = scope
            .head
            .clone()
            .ok_or_else(|| fail("MERGE_HEAD", "The cloud game has no source head."))?;
        commit(&head)?;
        let credential = self.merge_credential(state)?;
        let game = text(state.binding.as_ref().unwrap(), "gameId")?.to_owned();
        let local = op.join("local");
        let cloud = op.join("cloud");
        let baseline = op.join("merge-base");
        let merged = op.join("merged");
        for path in [&local, &cloud, &baseline, &merged] {
            if path.exists() {
                std::fs::remove_dir_all(path).map_err(project::io)?;
            }
        }
        let route = format!("/games/{game}/source");
        for (version, target) in [(&base, &baseline), (&head, &cloud)] {
            workflow::phase(
                dir,
                state,
                "downloading",
                "Read the exact source version used by this review.",
            )?;
            let request = json!({"commitId":version,"sourceIgnore":scope.manifest(),"rulePaths":scope.cloud.files.keys().collect::<Vec<_>>()});
            let snapshot = if target == &baseline {
                self.source_api(
                    dir,
                    state,
                    "GET",
                    &format!("{route}?scopeVersion=1&purpose=compare&commitId={version}"),
                    None,
                )
                .await?
            } else {
                self.source_api(dir, state, "POST", &route, Some(request))
                    .await?
            };
            if snapshot["head"] != version.as_str() || snapshot["scopeVersion"] != 1 {
                return Err(fail(
                    "SOURCE_CHANGED",
                    "The server returned a different source version.",
                ));
            }
            let listed = download::validate_snapshot(&snapshot)?;
            state
                .source_paths
                .extend(listed.iter().map(|file| file.path.clone()));
            self.download_source(dir, state, &game, &snapshot, target)
                .await?;
        }
        workflow::phase(
            dir,
            state,
            "snapshot",
            "Freeze local source before reviewing cloud changes.",
        )?;
        let local_files = project::scan_scoped_strict(
            root,
            &before.build,
            false,
            &state.source_paths,
            &scope.rules,
        )?;
        project::copy_snapshot(root, &local, &local_files)?;
        scope.local.write(&local)?;
        if ignore::Rules::read_fixed(root, &before.build, &state.source_paths, &scope.local)?
            != scope.local
        {
            return Err(fail(
                "IGNORE_CHANGED",
                "Local exclusion rules changed; cancel and review again.",
            ));
        }
        workflow::phase(
            dir,
            state,
            "merging",
            "Join local and cloud changes in a private snapshot.",
        )?;
        state.conflicts = files::merge(
            &baseline,
            &local,
            &cloud,
            &merged,
            &before.build,
            &state.source_paths,
            &scope.rules,
        )
        .await?;
        let local_files = project::scan_scoped_strict(
            &local,
            &before.build,
            false,
            &state.source_paths,
            &scope.rules,
        )?;
        let cloud_files = project::scan_scoped_strict(
            &cloud,
            &before.build,
            false,
            &state.source_paths,
            &scope.rules,
        )?;
        // Exclusion rules were already separately reviewed; text merging must not reinterpret them.
        scope.rules.write(&merged)?;
        let result_files = project::scan_scoped_strict(
            &merged,
            &before.build,
            false,
            &state.source_paths,
            &scope.rules,
        )?;
        let review = Review {
            operation_id: state.operation.clone().unwrap(),
            revision: uuid::Uuid::new_v4().simple().to_string(),
            base,
            head,
            phase: "review".into(),
            changes: changes(&local_files, &result_files),
        };
        let record = Record {
            review: review.clone(),
            before,
            after: None,
            managed_paths: state.source_paths.clone(),
            binding: state.binding.clone().unwrap(),
            account_id: state
                .account_id
                .clone()
                .ok_or_else(|| fail("ACCOUNT_CHANGED", "Refresh the connected account."))?,
            credential,
            rules: scope.rules,
            local_rules: scope.local,
            local_files,
            cloud_files,
            result_files,
        };
        persist(&op, &record)?;
        state.cloud_merge = Some(review);
        workflow::phase(
            dir,
            state,
            if state.conflicts.is_empty() {
                "merge-review"
            } else {
                "conflicts"
            },
            "The project is unchanged. Resolve conflicts and review before applying.",
        )
    }

    pub(super) async fn finish_cloud_merge(
        &self,
        root: &Path,
        dir: &Path,
        state: &mut State,
        params: &Value,
        undo: bool,
    ) -> Result<Value> {
        let generation = self.0.generation.load(Ordering::SeqCst);
        let summary = state
            .cloud_merge
            .as_ref()
            .ok_or_else(|| fail("MERGE_REVIEW", "Prepare and review a cloud merge first."))?;
        if params["operationId"] != summary.operation_id || params["revision"] != summary.revision {
            return Err(fail(
                "MERGE_REVIEW",
                "The merge review changed. Review it again.",
            ));
        }
        if !summary
            .operation_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(fail("STATE_READ", "Invalid merge operation."));
        }
        let op = dir.join(&summary.operation_id);
        let mut record: Record = load(&record_path(&op))?;
        if record.review.revision != summary.revision
            || record.review.operation_id != summary.operation_id
            || record.binding != state.binding.clone().unwrap_or(Value::Null)
            || state.account_id.as_deref() != Some(record.account_id.as_str())
            || self.merge_credential(state)? != record.credential
        {
            return Err(fail(
                "MERGE_REVIEW",
                "The project or connected account changed. Review again.",
            ));
        }
        if pending(dir, state) {
            return Err(fail(
                "RECOVERY_REQUIRED",
                "Recover the interrupted merge before applying or undoing.",
            ));
        }
        if state.frozen_upload
            || state.server_job.is_some()
            || state.recovery_required
            || op.join("apply.json").exists()
        {
            return Err(fail(
                "RECOVERY_REQUIRED",
                "Finish or recover the pending Sync operation first.",
            ));
        }
        if undo {
            if record.review.phase != "applied"
                || state.head.as_deref() != Some(record.review.head.as_str())
            {
                return Err(fail(
                    "MERGE_FINISHED",
                    "This merge can no longer be undone.",
                ));
            }
        } else if record.review.phase != "review"
            || !state.conflicts.is_empty()
            || state.operation.as_deref() != Some(record.review.operation_id.as_str())
            || state.head != record.before.head
        {
            return Err(fail(
                "MERGE_REVIEW",
                "Resolve all conflicts and review the current merge first.",
            ));
        }
        let cloud = self.merge_permission(state).await?;
        if !undo && cloud["head"] != record.review.head {
            return Err(fail(
                "SOURCE_CHANGED",
                "Cloud source changed after this review. Prepare a new merge.",
            ));
        }
        for (snapshot, expected) in [
            ("local", &record.local_files),
            ("cloud", &record.cloud_files),
            ("merged", &record.result_files),
        ] {
            if project::scan_scoped_strict(
                &op.join(snapshot),
                &record.before.build,
                false,
                &record.managed_paths,
                &record.rules,
            )? != *expected
            {
                return Err(fail(
                    "SNAPSHOT_CHANGED",
                    "A retained merge snapshot changed. The project is unchanged.",
                ));
            }
        }
        if ignore::Rules::read_for(
            &op.join("merged"),
            &record.before.build,
            &record.managed_paths,
        )? != record.rules
        {
            return Err(fail(
                "SNAPSHOT_CHANGED",
                "The agreed exclusion rules in the merge snapshot changed.",
            ));
        }
        if ignore::Rules::read_for(root, &record.before.build, &record.managed_paths)?
            != if undo {
                record.rules.clone()
            } else {
                record.local_rules.clone()
            }
        {
            return Err(fail(
                "IGNORE_CHANGED",
                "Source exclusions changed after this review.",
            ));
        }
        let root_lock = self.lock(root);
        let _root_guard = root_lock.lock().await;
        self.check_generation(generation)?;
        let current = project::scan_scoped_strict(
            root,
            &record.before.build,
            false,
            &record.managed_paths,
            &record.rules,
        )?;
        let expected = if undo {
            &record.result_files
        } else {
            &record.local_files
        };
        if current != *expected {
            return Err(fail(
                "LOCAL_CHANGED",
                "Local source changed after this merge review.",
            ));
        }
        if !undo {
            let build = if op.join("merged").join(project::CONFIG).exists() {
                let build: project::Build = load(&op.join("merged").join(project::CONFIG))?;
                project::check_build(&build)?;
                build
            } else {
                record.before.build.clone()
            };
            record.after = Some(Basis {
                head: Some(record.review.head.clone()),
                base_snapshot: Some(workflow::replace_base(
                    dir,
                    &op.join("cloud"),
                    &record.before.build,
                    &record.managed_paths,
                    &record.rules,
                )?),
                build,
                source_paths: record
                    .result_files
                    .iter()
                    .map(|file| file.path.clone())
                    .collect(),
            });
        }
        // Keep the durable state pointing at this operation before its write intent.
        state.operation = Some(record.review.operation_id.clone());
        state.action = "merge".into();
        save(&dir.join("state.json"), state)?;
        record.review.phase = if undo { "undoing" } else { "applying" }.into();
        persist(&op, &record)?;
        state.operation = Some(record.review.operation_id.clone());
        state.action = "merge".into();
        state.cloud_merge = Some(record.review.clone());
        save(&dir.join("state.json"), state)?;
        let (from, to) = if undo {
            ("merged", "local")
        } else {
            ("local", "merged")
        };
        let result = project::apply_scoped(
            root,
            &op.join(from),
            &op.join(to),
            &op,
            &record.before.build,
            &record.managed_paths,
            &record.rules,
        );
        if let Err(error) = result {
            state.recovery_required = op.join("apply.json").exists();
            if !state.recovery_required {
                record.review.phase = if undo { "applied" } else { "review" }.into();
                persist(&op, &record)?;
                state.cloud_merge = Some(record.review.clone());
            }
            state.error = Some(error.message.clone());
            save(&dir.join("state.json"), state)?;
            return Err(error);
        }
        if undo {
            record.before.restore(state, Some(&record.review.head));
        } else {
            record
                .after
                .as_ref()
                .unwrap()
                .restore(state, Some(&record.review.head));
        }
        record.review.phase = if undo { "undone" } else { "applied" }.into();
        persist(&op, &record)?;
        state.cloud_merge = Some(record.review);
        state.phase = "ready".into();
        state.error = None;
        state.recovery_required = false;
        save(&dir.join("state.json"), state)?;
        Ok(json!({"state":state}))
    }
}
