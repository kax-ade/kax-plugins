//! Metadata review precedes source reads and freezes only an accepted exact selection.
use super::super::{
    fail, ignore, load, operation_dir, project, save, workflow::phase, Result, State,
};
use super::*;
use serde_json::{json, Value};
use std::{fs::File, io::Read, path::Path};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub revision: String,
    pub plan: Plan,
    pub confirmed: bool,
    #[serde(default)]
    versions: Vec<Version>,
    build: project::Build,
    rules: ignore::Rules,
    head: Option<String>,
}

fn room(state: &State, metadata: Option<&Value>) -> Result<Room> {
    let mut held = state.source_paths.clone();
    if let Some(metadata) = metadata {
        for value in metadata["paths"]
            .as_array()
            .ok_or_else(|| fail("SOURCE_RESPONSE", "Cloud source path metadata is missing."))?
        {
            let path = value
                .as_str()
                .ok_or_else(|| fail("SOURCE_RESPONSE", "Cloud source path metadata is invalid."))?;
            project::safe(path)?;
            held.insert(path.into());
        }
    }
    // Upload replaces the source tree. No cloud bytes are carried and build
    // settings travel only in the manifest, so neither invents a reserved file.
    Ok(Room {
        held,
        ..Room::default()
    })
}

pub(in crate::gear_zero_sync) fn inspect(
    root: &Path,
    state: &State,
    rules: &ignore::Rules,
) -> Result<Plan> {
    let inventory = project::inventory_scoped(root, &state.build, &state.source_paths, rules)?;
    Ok(plan(&inventory, &room(state, None)?, Limits::default()))
}

fn current(root: &Path, dir: &Path, state: &State, rules: &ignore::Rules) -> Result<Review> {
    let op = operation_dir(dir, state)?;
    let metadata_path = op.join("source-metadata.json");
    let metadata: Option<Value> =
        if state.binding.is_some() && (state.ignore_supported || metadata_path.exists()) {
            Some(load(&metadata_path)?)
        } else {
            None
        };
    if metadata
        .as_ref()
        .is_some_and(|m| m["head"].as_str() != state.scope.as_ref().and_then(|s| s.head.as_deref()))
    {
        return Err(fail(
            "SOURCE_CHANGED",
            "Source metadata differs from the pinned scope.",
        ));
    }
    let mut room = room(state, metadata.as_ref())?;
    let inventory = project::inventory_scoped(root, &state.build, &room.held, rules)?;
    if state.binding.is_some() && metadata.is_none() {
        // Legacy services cannot prove which reference paths the cloud holds.
        // Keep all included source rather than trim a potentially held path.
        room.held.extend(inventory.iter().map(|f| f.path.clone()));
    }
    let plan = plan(&inventory, &room, Limits::default());
    let versions = plan
        .taken
        .iter()
        .filter(|_| plan.over.is_none())
        .map(|selected| {
            let metadata = open(root, &selected.path)?
                .metadata()
                .map_err(project::io)?;
            if !metadata.is_file() || metadata.len() != selected.bytes {
                return Err(fail(
                    "SOURCE_PLAN_CHANGED",
                    "Source changed while reviewing metadata.",
                ));
            }
            Ok(version(&metadata))
        })
        .collect::<Result<_>>()?;
    Ok(Review {
        revision: uuid::Uuid::new_v4().simple().to_string(),
        plan,
        versions,
        confirmed: false,
        build: state.build.clone(),
        rules: rules.clone(),
        head: state.scope.as_ref().and_then(|s| s.head.clone()),
    })
}
fn same(a: &Review, b: &Review) -> bool {
    a.versions == b.versions
        && a.plan == b.plan
        && a.build == b.build
        && a.rules == b.rules
        && a.head == b.head
}

pub(in crate::gear_zero_sync) fn prepare(
    root: &Path,
    dir: &Path,
    state: &mut State,
    rules: &ignore::Rules,
) -> Result<bool> {
    let next = current(root, dir, state, rules)?;
    if let Some(previous) = &state.source_plan {
        if same(previous, &next) && previous.confirmed && previous.plan.over.is_none() {
            return Ok(true);
        }
    }
    // A selection without omissions needs no extra consent beyond the ordinary
    // upload review. Omissions and blockers always get a durable review first.
    let confirmed =
        state.source_plan.is_none() && next.plan.held_back.is_empty() && next.plan.over.is_none();
    state.source_plan = Some(Review { confirmed, ..next });
    save(&dir.join("state.json"), state)?;
    if !confirmed {
        phase(
            dir,
            state,
            "source-plan",
            "Review source upload limits and files kept on this machine before continuing.",
        )?;
    }
    Ok(confirmed)
}

pub(in crate::gear_zero_sync) fn confirm(
    root: &Path,
    dir: &Path,
    state: &mut State,
    params: &Value,
) -> Result<Value> {
    let previous = state
        .source_plan
        .as_ref()
        .filter(|r| r.revision == params["sourcePlanRevision"].as_str().unwrap_or_default())
        .ok_or_else(|| {
            fail(
                "SOURCE_PLAN_CHANGED",
                "Refresh the source plan before confirming.",
            )
        })?;
    let next = current(root, dir, state, &previous.rules)?;
    if !same(previous, &next) {
        state.source_plan = Some(next);
        save(&dir.join("state.json"), state)?;
        return Err(fail(
            "SOURCE_PLAN_CHANGED",
            "Source paths, sizes, scope or cloud metadata changed. Review the new plan.",
        ));
    }
    if previous.plan.over.is_some() {
        return Err(fail("SOURCE_PLAN_LIMIT","Required or cloud-held source exceeds upload limits. Change the explicit scope or project, then cancel and review again."));
    }
    state.source_plan.as_mut().unwrap().confirmed = true;
    save(&dir.join("state.json"), state)?;
    Ok(json!({"state":state,"confirmed":true}))
}

#[cfg(target_os = "macos")]
fn open(root: &Path, path: &str) -> Result<File> {
    use rustix::fs::{open, openat, Mode, OFlags};
    let directory = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut dir = open(root, directory, Mode::empty()).map_err(|e| project::io(e.into()))?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        let flags = if parts.peek().is_some() {
            directory
        } else {
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK
        };
        dir = openat(&dir, part, flags, Mode::empty()).map_err(|e| project::io(e.into()))?;
    }
    Ok(File::from(dir))
}
#[cfg(windows)]
fn open(root: &Path, path: &str) -> Result<File> {
    cadre_daemon_support::win_fs::open_regular_read(root, Path::new(path)).map_err(project::io)
}
#[cfg(not(any(target_os = "macos", windows)))]
fn open(root: &Path, path: &str) -> Result<File> {
    File::open(project::contained(root, path)?).map_err(project::io)
}

#[cfg(unix)]
type Version = (u64, u64, u64, i64, i64, i64, i64, u32);
#[cfg(not(unix))]
type Version = (u64, Option<std::time::SystemTime>, bool);

#[cfg(unix)]
fn version(metadata: &std::fs::Metadata) -> Version {
    use std::os::unix::fs::MetadataExt;
    (
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
        metadata.mode(),
    )
}
#[cfg(not(unix))]
fn version(metadata: &std::fs::Metadata) -> Version {
    (
        metadata.len(),
        metadata.modified().ok(),
        metadata.permissions().readonly(),
    )
}

fn verified_read(file: &File, metadata: &std::fs::Metadata, size: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    file.take(size + 1)
        .read_to_end(&mut data)
        .map_err(project::io)?;
    if version(metadata) != version(&file.metadata().map_err(project::io)?)
        || data.len() as u64 != size
    {
        return Err(fail(
            "LOCAL_CHANGED",
            "Selected source changed while reading.",
        ));
    }
    Ok(data)
}

/// A private copy: bounded no-follow reads on the supported macOS route, with
/// metadata revalidation before/after and hashes frozen for all later retries.
pub(in crate::gear_zero_sync) fn snapshot(
    root: &Path,
    destination: &Path,
    dir: &Path,
    state: &State,
    rules: &ignore::Rules,
) -> Result<Vec<project::File>> {
    let review = state
        .source_plan
        .as_ref()
        .filter(|r| r.confirmed && r.plan.over.is_none())
        .ok_or_else(|| {
            fail(
                "SOURCE_PLAN_REQUIRED",
                "Confirm the current source selection first.",
            )
        })?;
    if !same(review, &current(root, dir, state, rules)?) {
        return Err(fail(
            "SOURCE_PLAN_CHANGED",
            "Source metadata changed before copying. Cancel and review again.",
        ));
    }
    std::fs::create_dir_all(destination).map_err(project::io)?;
    let mut files = Vec::new();
    let mut versions = Vec::new();
    for selected in &review.plan.taken {
        project::safe(&selected.path)?;
        let file = open(root, &selected.path)?;
        let metadata = file.metadata().map_err(project::io)?;
        if !metadata.is_file()
            || metadata.len() != selected.bytes
            || metadata.len() > project::MAX_FILE
        {
            return Err(fail(
                "LOCAL_CHANGED",
                "Selected source changed before copying.",
            ));
        }
        let data = verified_read(&file, &metadata, selected.bytes)?;
        versions.push((selected.path.clone(), version(&metadata)));
        if data.starts_with(b"version https://git-lfs.github.com/spec/v1\n") {
            return Err(fail(
                "LFS_UNSUPPORTED",
                "Git LFS pointer cannot be uploaded as source.",
            ));
        }
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 != 0 {
                "100755"
            } else {
                "100644"
            }
        };
        #[cfg(not(unix))]
        let mode = "100644";
        let output = destination.join(&selected.path);
        std::fs::create_dir_all(output.parent().unwrap()).map_err(project::io)?;
        std::fs::write(&output, &data).map_err(project::io)?;
        project::set_mode(&output, mode)?;
        files.push(project::File {
            path: selected.path.clone(),
            sha256: project::digest(&data),
            size: data.len() as u64,
            mode: mode.into(),
        });
    }
    if !same(review, &current(root, dir, state, rules)?) {
        return Err(fail(
            "SOURCE_PLAN_CHANGED",
            "Source metadata changed during copying. Cancel and review again.",
        ));
    }
    for (path, expected) in versions {
        if version(&open(root, &path)?.metadata().map_err(project::io)?) != expected {
            return Err(fail(
                "LOCAL_CHANGED",
                "Selected source changed during snapshot copying.",
            ));
        }
    }
    save(
        &operation_dir(dir, state)?.join("accepted-source-plan.json"),
        review,
    )?;
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn same_size_in_place_mutation_is_rejected_by_change_metadata() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("code");
        fs::write(&path, "old!").unwrap();
        let file = File::open(&path).unwrap();
        let before = file.metadata().unwrap();
        #[cfg(windows)]
        std::thread::sleep(std::time::Duration::from_millis(25));
        fs::write(&path, "new!").unwrap();
        assert_eq!(
            verified_read(&file, &before, 4).unwrap_err().code,
            "LOCAL_CHANGED"
        );
    }
    fn setup() -> (tempfile::TempDir, tempfile::TempDir, State, ignore::Rules) {
        let root = tempfile::tempdir().unwrap();
        let state_dir = tempfile::tempdir().unwrap();
        fs::write(root.path().join("index.html"), "game").unwrap();
        fs::write(root.path().join(".gitignore"), ".godot/\n").unwrap();
        let mut state = State::new(root.path(), "https://example.invalid".into());
        state.operation = Some("aabbcc".into());
        state.action = "push".into();
        let rules = ignore::Rules::read(root.path()).unwrap();
        (root, state_dir, state, rules)
    }
    #[test]
    fn oversize_required_source_blocks_but_expendable_reference_requires_durable_consent() {
        let (root, dir, mut state, rules) = setup();
        fs::create_dir_all(root.path().join("references/chat")).unwrap();
        File::create(root.path().join("references/chat/capture.bin"))
            .unwrap()
            .set_len(project::MAX_FILE + 1)
            .unwrap();
        assert!(!prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        assert_eq!(state.phase, "source-plan");
        let review = state.source_plan.as_ref().unwrap();
        assert_eq!(review.plan.held_back.len(), 1);
        assert!(review.plan.over.is_none());
        let revision = review.revision.clone();
        confirm(
            root.path(),
            dir.path(),
            &mut state,
            &json!({"sourcePlanRevision":revision}),
        )
        .unwrap();
        let destination = dir.path().join("copy");
        let files = snapshot(root.path(), &destination, dir.path(), &state, &rules).unwrap();
        assert!(files.iter().any(|f| f.path == "index.html"));
        assert!(!destination.join("references/chat/capture.bin").exists());
        assert_eq!(
            fs::metadata(root.path().join("references/chat/capture.bin"))
                .unwrap()
                .len(),
            project::MAX_FILE + 1
        );
        assert!(operation_dir(dir.path(), &state)
            .unwrap()
            .join("accepted-source-plan.json")
            .is_file());
        File::create(root.path().join("required.gd"))
            .unwrap()
            .set_len(project::MAX_FILE + 1)
            .unwrap();
        assert!(!prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        assert_eq!(
            state
                .source_plan
                .as_ref()
                .unwrap()
                .plan
                .over
                .as_ref()
                .unwrap()
                .limit,
            "file"
        );
        let revision = state.source_plan.as_ref().unwrap().revision.clone();
        assert_eq!(
            confirm(
                root.path(),
                dir.path(),
                &mut state,
                &json!({"sourcePlanRevision":revision})
            )
            .unwrap_err()
            .code,
            "SOURCE_PLAN_LIMIT"
        );
    }
    #[test]
    fn same_size_edits_after_acceptance_require_a_new_review() {
        let (root, dir, mut state, rules) = setup();
        assert!(prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        let original = fs::read(root.path().join("index.html")).unwrap();
        fs::write(root.path().join("index.html"), vec![b'x'; original.len()]).unwrap();
        assert_eq!(
            snapshot(
                root.path(),
                &dir.path().join("copy"),
                dir.path(),
                &state,
                &rules
            )
            .unwrap_err()
            .code,
            "SOURCE_PLAN_CHANGED"
        );
        assert!(!prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        assert!(!state.source_plan.as_ref().unwrap().confirmed);
    }
    #[test]
    fn selected_metadata_changes_invalidate_consent_and_new_required_files_cannot_disappear() {
        let (root, dir, mut state, rules) = setup();
        assert!(prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        fs::write(root.path().join("new.gd"), "required").unwrap();
        assert_eq!(
            snapshot(
                root.path(),
                &dir.path().join("copy"),
                dir.path(),
                &state,
                &rules
            )
            .unwrap_err()
            .code,
            "SOURCE_PLAN_CHANGED"
        );
        assert!(!prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        let revision = state.source_plan.as_ref().unwrap().revision.clone();
        confirm(
            root.path(),
            dir.path(),
            &mut state,
            &json!({"sourcePlanRevision":revision}),
        )
        .unwrap();
        let files = snapshot(
            root.path(),
            &dir.path().join("copy"),
            dir.path(),
            &state,
            &rules,
        )
        .unwrap();
        assert!(files.iter().any(|f| f.path == "new.gd"));
        fs::write(root.path().join("new.gd"), "later growth").unwrap();
        assert_eq!(
            snapshot(
                root.path(),
                &dir.path().join("another"),
                dir.path(),
                &state,
                &rules
            )
            .unwrap_err()
            .code,
            "SOURCE_PLAN_CHANGED"
        );
    }
    #[test]
    fn legacy_bound_uploads_keep_all_references_without_path_metadata() {
        let (root, dir, mut state, rules) = setup();
        state.binding = Some(json!({"gameId":"legacy"}));
        assert!(!state.ignore_supported);
        assert!(prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        fs::create_dir_all(root.path().join("references/chat")).unwrap();
        File::create(root.path().join("references/chat/unknown-cloud.png"))
            .unwrap()
            .set_len(project::MAX_FILE + 1)
            .unwrap();
        assert!(!prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        let plan = &state.source_plan.as_ref().unwrap().plan;
        assert!(plan.held_back.is_empty());
        assert!(plan.over.is_some());
    }
    #[test]
    fn pinned_cloud_paths_protect_case_aliases_even_when_not_in_old_local_base() {
        let (root, dir, mut state, rules) = setup();
        fs::create_dir_all(root.path().join("references/chat")).unwrap();
        File::create(root.path().join("references/chat/held.png"))
            .unwrap()
            .set_len(project::MAX_FILE + 1)
            .unwrap();
        state.binding = Some(json!({"gameId":"held"}));
        let op = operation_dir(dir.path(), &state).unwrap();
        fs::create_dir_all(&op).unwrap();
        save(
            &op.join("source-metadata.json"),
            &json!({"head":null,"paths":["references/chat/HELD.png"]}),
        )
        .unwrap();
        assert!(!prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        let p = &state.source_plan.as_ref().unwrap().plan;
        assert!(p.held_back.is_empty());
        assert!(p.over.is_some());
    }
    #[test]
    fn cloud_held_alias_under_generated_output_is_inventoried_and_blocks() {
        let (root, dir, mut state, rules) = setup();
        state.build = project::Build {
            kind: "godot".into(),
            output_dir: "dist".into(),
        };
        fs::create_dir_all(root.path().join("DIST")).unwrap();
        File::create(root.path().join("DIST/held.png"))
            .unwrap()
            .set_len(project::MAX_FILE + 1)
            .unwrap();
        state.binding = Some(json!({"gameId":"held"}));
        let op = operation_dir(dir.path(), &state).unwrap();
        save(
            &op.join("source-metadata.json"),
            &json!({"head":null,"paths":["dist/HELD.png"]}),
        )
        .unwrap();
        assert!(!prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        let plan = &state.source_plan.as_ref().unwrap().plan;
        assert!(plan.held_back.is_empty());
        assert_eq!(plan.over.as_ref().unwrap().largest[0].path, "DIST/held.png");
    }
    #[cfg(unix)]
    #[test]
    fn symlinked_selected_file_is_refused_before_copying_outside_bytes() {
        let (root, dir, mut state, rules) = setup();
        assert!(prepare(root.path(), dir.path(), &mut state, &rules).unwrap());
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "same").unwrap();
        fs::remove_file(root.path().join("index.html")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret"),
            root.path().join("index.html"),
        )
        .unwrap();
        assert_eq!(
            snapshot(
                root.path(),
                &dir.path().join("copy"),
                dir.path(),
                &state,
                &rules
            )
            .unwrap_err()
            .code,
            "SYMLINK"
        );
        assert!(!dir.path().join("copy/index.html").exists());
    }
    #[cfg(windows)]
    #[test]
    fn junctioned_selected_directory_is_refused_before_reading_outside_bytes() {
        let (root, _dir, _state, _rules) = setup();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "outside").unwrap();
        use std::os::windows::process::CommandExt as _;
        let linked = root.path().join("linked");
        let status = cadre_process::command("cmd")
            .creation_flags(0x0800_0000)
            .args([
                "/C",
                "mklink",
                "/J",
                &linked.to_string_lossy(),
                &outside.path().to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J should succeed");
        assert!(
            open(root.path(), "linked/secret.txt").is_err(),
            "no-follow open must refuse NTFS junctions"
        );
    }
}
