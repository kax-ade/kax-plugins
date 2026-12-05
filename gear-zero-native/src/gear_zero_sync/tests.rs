use super::{project::*, *};

#[test]
fn custom_cover_content_accepts_image_size_without_raising_text_limits() {
    use base64::Engine;
    let content = base64::engine::general_purpose::STANDARD.encode(vec![0; 8 * 1024 * 1024]);
    let params = json!({"contentBase64": content});
    assert!(cover_content(&params).unwrap() == content);
    assert_eq!(
        text(&json!({"title": "A".repeat(4097)}), "title")
            .unwrap_err()
            .code,
        "INVALID_PARAMS"
    );
    for invalid in [
        json!({}),
        json!({"contentBase64": null}),
        json!({"contentBase64": 123}),
        json!({"contentBase64": ""}),
        json!({"contentBase64": "A".repeat(content.len() + 1)}),
    ] {
        assert_eq!(cover_content(&invalid).unwrap_err().code, "COVER");
    }
}

fn put(root: &Path, path: &str, content: &[u8]) {
    std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
    std::fs::write(root.join(path), content).unwrap();
}
fn config() -> Build {
    Build {
        kind: "static".into(),
        output_dir: ".".into(),
    }
}

#[test]
#[cfg_attr(
    windows,
    ignore = "Gear Zero Sync is macOS-only; its Unix semantics fail on Windows, see #783"
)]
fn overwrite_result_survives_retries_and_counts_only_managed_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("user");
    let cloud = temp.path().join("cloud");
    let op = temp.path().join("op");
    for dir in [&root, &cloud] {
        put(dir, ".gitignore", b"*.tmp\n");
        put(dir, "same.txt", b"same");
    }
    put(&root, "main.txt", b"local");
    put(&root, "old.txt", b"delete me");
    put(&root, "blocked/keep.tmp", b"protected");
    put(&cloud, "main.txt", b"cloud");
    put(&cloud, "blocked", b"new");
    let rules = ignore::Rules::read(&root).unwrap();
    let paths = Default::default();
    assert!(overwrite_scoped(&root, &cloud, &op, &config(), &paths, &rules).is_err());
    assert!(op.join("apply.json").exists());
    assert!(
        !root.join("old.txt").exists(),
        "deletions happen before the blocked addition"
    );
    assert_eq!(
        std::fs::read(root.join("blocked/keep.tmp")).unwrap(),
        b"protected"
    );
    // Resolve the protected-directory obstruction without discarding its files.
    std::fs::rename(root.join("blocked"), root.join("saved.tmp")).unwrap();
    recover(&root, &op.join("overwrite-before"), &op).unwrap();
    assert_eq!(std::fs::read(root.join("old.txt")).unwrap(), b"delete me");
    assert_eq!(
        std::fs::read(root.join("saved.tmp/keep.tmp")).unwrap(),
        b"protected"
    );
    let changes = overwrite_scoped(&root, &cloud, &op, &config(), &paths, &rules).unwrap();
    assert_eq!(
        changes,
        LocalChanges {
            added: vec!["blocked".into()],
            modified: vec!["main.txt".into()],
            deleted: vec!["old.txt".into()]
        }
    );
    // Simulate a retry after writes completed but the common-base save failed.
    assert_eq!(
        overwrite_scoped(&root, &cloud, &op, &config(), &paths, &rules).unwrap(),
        changes
    );
    put(&root, "during-retry.txt", b"new local edit");
    put(&root, "keep.tmp", b"still protected");
    let retried = overwrite_scoped(&root, &cloud, &op, &config(), &paths, &rules).unwrap();
    assert_eq!(retried.deleted, ["during-retry.txt", "old.txt"]);
    assert_eq!(
        std::fs::read(root.join("keep.tmp")).unwrap(),
        b"still protected"
    );
    let next = temp.path().join("next-operation");
    assert_eq!(
        overwrite_scoped(&root, &cloud, &next, &config(), &paths, &rules).unwrap(),
        LocalChanges::default()
    );
    put(&op, "local-sync-before.json", b"broken");
    put(&root, "main.txt", b"keep this edit");
    let error = overwrite_scoped(&root, &cloud, &op, &config(), &paths, &rules).unwrap_err();
    assert_eq!(error.code, "LOCAL_SYNC_RESULT_READ");
    assert!(error.message.contains("请取消本轮任务后重新拉取"));
    assert_eq!(
        std::fs::read(root.join("main.txt")).unwrap(),
        b"keep this edit"
    );
}

#[test]
fn assistance_delivery_receipt_survives_successful_writeback() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let op = temp.path().join("op");
    for dir in [&root, &op.join("local"), &op.join("merged")] {
        put(dir, "index.html", b"fixed");
    }
    let mut state = State::new(&root, "http://127.0.0.1:8082".into());
    state.build = config();
    state.binding = Some(json!({"gameId":"game","helpRequestId":"help_1"}));
    state.server_job = Some("import_1".into());
    workflow::writeback_upload(&root, temp.path(), &op, &mut state, "new-head").unwrap();
    assert_eq!(state.help_import_id.as_deref(), Some("import_1"));
    assert!(state.server_job.is_none());
    let restored: State = load(&temp.path().join("state.json")).unwrap();
    assert_eq!(restored.help_import_id, state.help_import_id);
}

#[test]
fn directory_browser_lists_only_selectable_children_and_fences_navigation() {
    let dir = tempfile::tempdir().unwrap();
    for path in [
        "games/鱼塘 小馆/index.html",
        "empty/.keep",
        ".git/config",
        "node_modules/pkg/index.js",
    ] {
        put(dir.path(), path, b"fixture");
    }
    put(dir.path(), "README.md", b"file");
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("games"), dir.path().join("link")).unwrap();
    assert_eq!(
        directories(dir.path(), ".").unwrap(),
        vec!["empty", "games"]
    );
    assert_eq!(directories(dir.path(), "games").unwrap(), vec!["鱼塘 小馆"]);
    assert!(directories(dir.path(), "empty").unwrap().is_empty());
    for path in [
        "..",
        "/tmp",
        "games/../empty",
        ".git",
        "missing",
        "README.md",
    ] {
        assert!(directories(dir.path(), path).is_err(), "{path}");
    }
    #[cfg(unix)]
    assert!(directories(dir.path(), "link").is_err());
}

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[test]
fn edits_during_upload_do_not_turn_unapplied_cloud_changes_into_deletions() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user");
    let op = dir.path().join("op");
    let base = dir.path().join("base");
    let local = op.join("local");
    let cloud = op.join("merged");
    for root in [&base, &local, &cloud, &user] {
        put(root, "game.js", b"original");
    }
    put(&cloud, "cloud-only.js", b"cloud improvement");
    put(&user, "game.js", b"kept editing");
    let mut state = State::new(&user, "https://zero-staging.alayalab.ai".into());
    state.head = Some("old-head".into());
    workflow::writeback_upload(&user, dir.path(), &op, &mut state, "new-head").unwrap();
    assert_eq!(state.head.as_deref(), Some("old-head"));
    assert!(state.base_snapshot.is_none());
    let result = dir.path().join("next-merge");
    assert!(merge(
        &base,
        &user,
        &cloud,
        &result,
        &config(),
        &Default::default()
    )
    .unwrap()
    .is_empty());
    assert_eq!(
        std::fs::read(result.join("cloud-only.js")).unwrap(),
        b"cloud improvement"
    );
    assert_eq!(
        std::fs::read(result.join("game.js")).unwrap(),
        b"kept editing"
    );
}

#[test]
fn file_directory_conflict_choices_use_real_paths_and_preserve_selected_tree() {
    for choice in ["local", "cloud"] {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base");
        let local = dir.path().join("local");
        let cloud = dir.path().join("cloud");
        let merged = dir.path().join("merged");
        put(&base, "clash", b"old");
        put(&local, "clash/child", b"local-child");
        put(&cloud, "clash", b"cloud-file");
        assert_eq!(
            merge(
                &base,
                &local,
                &cloud,
                &merged,
                &config(),
                &Default::default()
            )
            .unwrap(),
            vec!["clash"]
        );
        choose_tree(
            &merged,
            &dir.path().join(choice),
            "clash",
            &config(),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            scan(&merged, &config(), false, &Default::default()).unwrap(),
            scan(
                &dir.path().join(choice),
                &config(),
                false,
                &Default::default()
            )
            .unwrap()
        );
        assert_eq!(std::fs::read(cloud.join("clash")).unwrap(), b"cloud-file");
    }
}

#[test]
fn excludes_credentials_but_keeps_source_config_and_lockfile() {
    let root = tempfile::tempdir().unwrap();
    for name in [
        "index.html",
        ".env",
        ".env.local",
        ".env.example",
        "node_modules/private.js",
        ".git/config",
        "package-lock.json",
    ] {
        put(root.path(), name, b"x");
    }
    let files = scan(root.path(), &config(), false, &Default::default()).unwrap();
    assert_eq!(
        files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        vec![".env.example", "index.html", "package-lock.json"]
    );
    for bad in [
        "../x",
        "/tmp/x",
        "a/../x",
        "C:\\x",
        ".git/config",
        "x/.env",
        "private.pem",
        ".gitmodules",
    ] {
        assert!(safe(bad).is_err(), "{bad}");
    }
}
#[test]
fn merges_both_sides_and_preserves_real_git_index() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base");
    let local = dir.path().join("local");
    let cloud = dir.path().join("cloud");
    let merged = dir.path().join("merged");
    let user = dir.path().join("user");
    for root in [&base, &local, &cloud, &user] {
        put(root, "index.html", b"one\ntwo\nthree\nfour\nfive\n");
    }
    put(&local, "index.html", b"ONE\ntwo\nthree\nfour\nfive\n");
    put(&user, "index.html", b"ONE\ntwo\nthree\nfour\nfive\n");
    put(&cloud, "index.html", b"one\ntwo\nthree\nfour\nFIVE\n");
    put(&user, ".git/index", b"sentinel");
    assert!(merge(
        &base,
        &local,
        &cloud,
        &merged,
        &config(),
        &Default::default()
    )
    .unwrap()
    .is_empty());
    apply(
        &user,
        &local,
        &merged,
        dir.path(),
        &config(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(user.join("index.html")).unwrap(),
        b"ONE\ntwo\nthree\nfour\nFIVE\n"
    );
    assert_eq!(std::fs::read(user.join(".git/index")).unwrap(), b"sentinel");
}
#[test]
fn conflicting_text_and_binary_wait_without_changing_local() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base");
    let local = dir.path().join("local");
    let cloud = dir.path().join("cloud");
    let merged = dir.path().join("merged");
    for (root, value) in [
        (&base, b"old".as_slice()),
        (&local, b"local".as_slice()),
        (&cloud, b"cloud".as_slice()),
    ] {
        put(root, "code.txt", value);
        put(root, "image.bin", &[&[0], value].concat());
    }
    assert_eq!(
        merge(
            &base,
            &local,
            &cloud,
            &merged,
            &config(),
            &Default::default()
        )
        .unwrap(),
        vec!["code.txt", "image.bin"]
    );
    assert_eq!(std::fs::read(local.join("code.txt")).unwrap(), b"local");
}
#[test]
fn refuses_writeback_when_user_kept_editing() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before");
    let after = dir.path().join("after");
    let user = dir.path().join("user");
    put(&before, "game.js", b"before");
    put(&after, "game.js", b"after");
    put(&user, "game.js", b"user kept editing");
    assert!(apply(
        &user,
        &before,
        &after,
        dir.path(),
        &config(),
        &Default::default()
    )
    .is_err());
    assert_eq!(
        std::fs::read(user.join("game.js")).unwrap(),
        b"user kept editing"
    );
}
#[test]
fn file_directory_replacements_and_deletions_are_reversible() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before");
    let after = dir.path().join("after");
    let user = dir.path().join("user");
    for root in [&before, &user] {
        put(root, "was-file", b"old");
        put(root, "was-dir/child", b"child");
        put(root, "removed", b"gone");
    }
    put(&after, "was-file/child", b"new-child");
    put(&after, "was-dir", b"new-file");
    apply(
        &user,
        &before,
        &after,
        dir.path(),
        &config(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        scan(&user, &config(), false, &Default::default()).unwrap(),
        scan(&after, &config(), false, &Default::default()).unwrap()
    );
    apply(
        &user,
        &after,
        &before,
        dir.path(),
        &config(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        scan(&user, &config(), false, &Default::default()).unwrap(),
        scan(&before, &config(), false, &Default::default()).unwrap()
    );
}
#[test]
fn delete_modify_conflict_requires_explicit_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base");
    let local = dir.path().join("local");
    let cloud = dir.path().join("cloud");
    let merged = dir.path().join("merged");
    put(&base, "code.txt", b"old");
    std::fs::create_dir_all(&local).unwrap();
    put(&cloud, "code.txt", b"cloud");
    assert_eq!(
        merge(
            &base,
            &local,
            &cloud,
            &merged,
            &config(),
            &Default::default()
        )
        .unwrap(),
        vec!["code.txt"]
    );
    assert!(!local.join("code.txt").exists());
}
#[test]
fn interrupted_write_restores_only_unchanged_applied_files() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before");
    let after = dir.path().join("after");
    let user = dir.path().join("user");
    put(&before, "game.js", b"old");
    put(&after, "game.js", b"new");
    put(&user, "game.js", b"new");
    save(&dir.path().join("apply.json"),&json!({"before":scan(&before,&config(),false, &Default::default()).unwrap(),"after":scan(&after,&config(),false, &Default::default()).unwrap(),"applied":["game.js"]})).unwrap();
    recover(&user, &before, dir.path()).unwrap();
    assert_eq!(std::fs::read(user.join("game.js")).unwrap(), b"old");
    save(&dir.path().join("apply.json"),&json!({"before":scan(&before,&config(),false, &Default::default()).unwrap(),"after":scan(&after,&config(),false, &Default::default()).unwrap(),"applied":["game.js"]})).unwrap();
    put(&user, "game.js", b"edited after interruption");
    assert!(recover(&user, &before, dir.path()).is_err());
    assert_eq!(
        std::fs::read(user.join("game.js")).unwrap(),
        b"edited after interruption"
    );
}
#[cfg(unix)]
#[test]
fn refuses_symlinks_and_never_reads_outside_root() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    put(outside.path(), "private", b"secret");
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
    assert!(scan(dir.path(), &config(), false, &Default::default()).is_err());
    assert!(contained(dir.path(), "link/private").is_err());
}

#[test]
fn recovery_uses_exact_displaced_editor_bytes_and_rejects_unsafe_backup() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before");
    let after = dir.path().join("after");
    let user = dir.path().join("user");
    put(&before, "game.js", b"original");
    put(&after, "game.js", b"uploaded");
    put(&user, "game.js", b"uploaded");
    let backup = ".gear-zero/sync-recovery/0123456789abcdef0123456789abcdef";
    put(&user, backup, b"editor saved during atomic exchange");
    let mut journal = json!({"before":scan(&before,&config(),false, &Default::default()).unwrap(),"after":scan(&after,&config(),false, &Default::default()).unwrap(),"applied":["game.js"],"backups":{"game.js":backup}});
    save(&dir.path().join("apply.json"), &journal).unwrap();
    recover(&user, &before, dir.path()).unwrap();
    assert_eq!(
        std::fs::read(user.join("game.js")).unwrap(),
        b"editor saved during atomic exchange"
    );
    put(&user, "game.js", b"uploaded");
    journal["backups"]["game.js"] = json!(".gear-zero/sync-recovery/../../outside");
    save(&dir.path().join("apply.json"), &journal).unwrap();
    assert!(recover(&user, &before, dir.path()).is_err());
    assert_eq!(std::fs::read(user.join("game.js")).unwrap(), b"uploaded");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "Gear Zero Sync is macOS-only; its Unix semantics fail on Windows, see #783"
)]
fn configured_output_exclusion_keeps_build_scripts_and_executable_modes() {
    let root = tempfile::tempdir().unwrap();
    for path in [
        "scripts/build/run.sh",
        "build/config.js",
        "dist/source.js",
        "public-out/index.html",
    ] {
        put(root.path(), path, b"source");
    }
    set_mode(&root.path().join("scripts/build/run.sh"), "100755").unwrap();
    let build = Build {
        kind: "npm".into(),
        output_dir: "public-out".into(),
    };
    let files = scan(root.path(), &build, false, &Default::default()).unwrap();
    assert_eq!(files.len(), 3);
    assert!(files
        .iter()
        .any(|f| f.path == "scripts/build/run.sh" && f.mode == "100755"));
}

/// A recovery interrupted before the `cadre.` rename journalled its source as an absolute path in
/// the old `gear-zero-sync/` state directory, which the rename then moved. Recovery after the
/// upgrade must restore from the operation's snapshot where it is now, not fail on the stale path.
#[test]
#[cfg_attr(
    windows,
    ignore = "Gear Zero Sync is macOS-only; its Unix semantics fail on Windows, see #783"
)]
fn a_recovery_journalled_before_the_state_directory_moved_still_restores() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before");
    let after = dir.path().join("after");
    let user = dir.path().join("user");
    put(&before, "game.js", b"old");
    put(&after, "game.js", b"uploaded");
    put(&user, "game.js", b"uploaded");
    let moved_away = dir
        .path()
        .join("gear-zero-sync-before-the-rename")
        .join("game.js");
    let backup = ".gear-zero/sync-recovery/0123456789abcdef0123456789abcdef";
    let old = scan(&before, &config(), false, &Default::default()).unwrap();
    let uploaded = scan(&after, &config(), false, &Default::default()).unwrap();
    save(&dir.path().join("apply.json"),&json!({"before":old,"after":uploaded,"applied":["game.js"],"restoring":{"game.js":{"expected":uploaded[0],"desired":old[0],"source":moved_away,"backup":backup}}})).unwrap();

    recover(&user, &before, dir.path()).unwrap();

    assert_eq!(std::fs::read(user.join("game.js")).unwrap(), b"old");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "Gear Zero Sync is macOS-only; its Unix semantics fail on Windows, see #783"
)]
fn a_second_interrupted_recovery_keeps_its_displaced_file_and_mode() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before");
    let after = dir.path().join("after");
    let user = dir.path().join("user");
    put(&before, "game.js", b"old");
    put(&after, "game.js", b"uploaded");
    put(&user, "game.js", b"old");
    let backup = ".gear-zero/sync-recovery/0123456789abcdef0123456789abcdef";
    put(&user, backup, b"saved during recovery");
    set_mode(&user.join(backup), "100755").unwrap();
    let old = scan(&before, &config(), false, &Default::default()).unwrap();
    let uploaded = scan(&after, &config(), false, &Default::default()).unwrap();
    save(&dir.path().join("apply.json"),&json!({"before":old,"after":uploaded,"applied":["game.js"],"restoring":{"game.js":{"expected":uploaded[0],"desired":old[0],"source":before.join("game.js"),"backup":backup}}})).unwrap();
    recover(&user, &before, dir.path()).unwrap();
    assert_eq!(
        std::fs::read(user.join("game.js")).unwrap(),
        b"saved during recovery"
    );
    assert_eq!(
        scan(&user, &config(), false, &Default::default()).unwrap()[0].mode,
        "100755"
    );
}

#[test]
fn mode_only_changes_are_restored() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before");
    let after = dir.path().join("after");
    let user = dir.path().join("user");
    for root in [&before, &after, &user] {
        put(root, "run.sh", b"same bytes");
    }
    set_mode(&after.join("run.sh"), "100755").unwrap();
    set_mode(&user.join("run.sh"), "100755").unwrap();
    save(&dir.path().join("apply.json"),&json!({"before":scan(&before,&config(),false, &Default::default()).unwrap(),"after":scan(&after,&config(),false, &Default::default()).unwrap(),"applied":["run.sh"]})).unwrap();
    recover(&user, &before, dir.path()).unwrap();
    assert_eq!(
        scan(&user, &config(), false, &Default::default()).unwrap()[0].mode,
        "100644"
    );
}

#[test]
fn structural_recovery_can_resume_after_all_files_are_restored() {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before");
    let after = dir.path().join("after");
    let user = dir.path().join("user");
    put(&before, "a/child", b"original");
    put(&after, "a", b"uploaded");
    put(&user, "a/child", b"original");
    let backup = ".gear-zero/sync-recovery/0123456789abcdef0123456789abcdef";
    put(&user, backup, b"uploaded");
    let old = scan(&before, &config(), false, &Default::default()).unwrap();
    let uploaded = scan(&after, &config(), false, &Default::default()).unwrap();
    save(&dir.path().join("apply.json"),&json!({"before":old,"after":uploaded,"applied":["a/child","a"],"restoring":{"a":{"expected":uploaded[0],"desired":null,"source":before.join("a"),"backup":backup}}})).unwrap();
    recover(&user, &before, dir.path()).unwrap();
    assert_eq!(std::fs::read(user.join("a/child")).unwrap(), b"original");
    assert!(!dir.path().join("apply.json").exists());

    // The symmetric replacement: the original ancestor file is restored,
    // so probing the now-absent descendant returns ENOTDIR rather than ENOENT.
    save(
        &dir.path().join("apply.json"),
        &json!({"before":uploaded,"after":old,"applied":["a","a/child"]}),
    )
    .unwrap();
    recover(&after, &after, dir.path()).unwrap();
    assert_eq!(std::fs::read(after.join("a")).unwrap(), b"uploaded");
    assert!(!dir.path().join("apply.json").exists());
}

#[test]
fn empty_download_completed_retry_preserves_later_user_edits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("user");
    let cloud = temp.path().join("cloud");
    let op = temp.path().join("op");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    put(&cloud, "nested/index.html", b"cloud");
    let rules = ignore::Rules::default();
    let paths = Default::default();
    let changes = apply_empty_download(&root, &cloud, &op, &config(), &paths, &rules).unwrap();
    assert_eq!(changes.added, ["nested/index.html"]);
    assert_eq!(
        apply_empty_download(&root, &cloud, &op, &config(), &paths, &rules).unwrap(),
        changes
    );
    put(&root, ".hidden", b"late hidden file");
    assert!(apply_empty_download(&root, &cloud, &op, &config(), &paths, &rules).is_ok());
    assert_eq!(
        std::fs::read(root.join(".hidden")).unwrap(),
        b"late hidden file"
    );
    std::fs::remove_file(root.join(".hidden")).unwrap();
    put(&root, "nested/index.html", b"edited cloud file");
    assert!(apply_empty_download(&root, &cloud, &op, &config(), &paths, &rules).is_ok());
    assert_eq!(
        std::fs::read(root.join("nested/index.html")).unwrap(),
        b"edited cloud file"
    );
}

#[test]
#[cfg_attr(
    windows,
    ignore = "Gear Zero Sync is macOS-only; its Unix semantics fail on Windows, see #783"
)]
fn empty_download_recovery_preserves_user_edits_and_recognizes_only_its_journal_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("user");
    let cloud = temp.path().join("cloud");
    let op = temp.path().join("op");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    put(&cloud, "nested/index.html", b"cloud");
    check_empty_download(&root, &op).unwrap();
    let files = scan(&cloud, &config(), false, &Default::default()).unwrap();
    put(&root, "nested/index.html", b"user edit");
    save(
        &op.join("apply.json"),
        &json!({"before":[],"after":files,"applied":["nested/index.html"]}),
    )
    .unwrap();
    assert!(recover(&root, &op.join("local"), &op).is_err());
    assert_eq!(
        std::fs::read(root.join("nested/index.html")).unwrap(),
        b"user edit"
    );
    // Simulate the user retaining their edit outside the download before recovery.
    std::fs::rename(
        root.join("nested/index.html"),
        temp.path().join("saved.html"),
    )
    .unwrap();
    put(&root, "nested/index.html", b"cloud");
    recover(&root, &op.join("local"), &op).unwrap();
    check_empty_download(&root, &op).unwrap();
    assert!(!root.join("nested/index.html").exists());
    put(
        &root,
        ".gear-zero/sync-recovery/not-this-task",
        b"user backup",
    );
    assert!(check_empty_download(&root, &op).is_err());
    std::fs::rename(
        root.join(".gear-zero/sync-recovery/not-this-task"),
        temp.path().join("saved-backup"),
    )
    .unwrap();
    let result = apply_empty_download(
        &root,
        &cloud,
        &op,
        &config(),
        &Default::default(),
        &ignore::Rules::default(),
    )
    .unwrap();
    assert_eq!(result.added, ["nested/index.html"]);
    assert_eq!(
        std::fs::read(temp.path().join("saved.html")).unwrap(),
        b"user edit"
    );
}

#[cfg(unix)]
#[test]
fn empty_download_refuses_a_replaced_parent_even_when_its_target_is_empty() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap().join("parent");
    let root = parent.join("game");
    std::fs::create_dir_all(&root).unwrap();
    let op = temp.path().join("op");
    check_empty_download(&root, &op).unwrap();
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(outside.join("game")).unwrap();
    std::fs::rename(&parent, temp.path().join("original-parent")).unwrap();
    std::os::unix::fs::symlink(&outside, &parent).unwrap();
    assert!(check_empty_download(&root, &op).is_err());
    assert!(std::fs::read_dir(outside.join("game"))
        .unwrap()
        .next()
        .is_none());
}

#[test]
fn empty_download_retries_after_recovery_directory_creation_without_a_journal() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("user");
    let cloud = temp.path().join("cloud");
    let op = temp.path().join("op");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    put(&cloud, "index.html", b"cloud");
    check_empty_download(&root, &op).unwrap();
    // Make the first journal save fail after recovery_path has created its directories.
    std::fs::create_dir(op.join("apply.json")).unwrap();
    assert!(apply_empty_download(
        &root,
        &cloud,
        &op,
        &config(),
        &Default::default(),
        &ignore::Rules::default()
    )
    .is_err());
    std::fs::remove_dir(op.join("apply.json")).unwrap();
    assert!(root.join(".gear-zero/sync-recovery").is_dir());
    apply_empty_download(
        &root,
        &cloud,
        &op,
        &config(),
        &Default::default(),
        &ignore::Rules::default(),
    )
    .unwrap();
    assert_eq!(std::fs::read(root.join("index.html")).unwrap(), b"cloud");
}

#[test]
fn empty_download_write_keeps_an_empty_directory_created_at_a_file_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("user");
    let cloud = temp.path().join("cloud");
    let op = temp.path().join("op");
    put(&cloud, "index.html", b"cloud");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    check_empty_download(&root, &op).unwrap();
    std::fs::create_dir(op.join("local")).unwrap();
    // Race the final empty check with an empty directory at a cloud file path.
    std::fs::create_dir(root.join("index.html")).unwrap();
    assert!(apply_scoped(
        &root,
        &op.join("local"),
        &cloud,
        &op,
        &config(),
        &Default::default(),
        &ignore::Rules::default()
    )
    .is_err());
    assert!(root.join("index.html").is_dir());
    assert!(std::fs::read_dir(root.join(".gear-zero/sync-recovery"))
        .unwrap()
        .next()
        .is_none());
}
