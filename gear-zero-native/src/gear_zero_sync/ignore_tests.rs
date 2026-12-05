use super::{
    ignore::{Rules, FILE},
    project::*,
    *,
};
use std::collections::BTreeSet;

fn put(root: &Path, path: &str, bytes: &[u8]) {
    std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
    std::fs::write(root.join(path), bytes).unwrap();
}
fn build() -> Build {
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
fn rules_skip_untracked_generated_directories_and_stats_count_whole_ignored_trees() {
    let dir = tempfile::tempdir().unwrap();
    for path in [
        "target/.gitignore",
        ".cache/.gitignore",
        "exported/.gitignore",
    ] {
        put(dir.path(), path, b"invalid\0rule");
    }
    let build = Build {
        kind: "godot".into(),
        output_dir: "exported".into(),
    };
    assert!(Rules::read_for(dir.path(), &build, &BTreeSet::new())
        .unwrap()
        .files
        .is_empty());
    put(dir.path(), "artifacts/clip:2026.log", b"12345");
    put(
        dir.path(),
        "artifacts/nested/.env",
        b"not read, only size counted",
    );
    let stats = ignore::stats(dir.path(), &rules(), &build, &BTreeSet::new()).unwrap();
    assert_eq!(stats["excludedFiles"], 5);
    assert_eq!(stats["bytes"], 68);
    put(dir.path(), FILE, &[0xff]);
    assert_eq!(
        Rules::read_for(dir.path(), &build, &BTreeSet::new())
            .unwrap_err()
            .code,
        "IGNORE_INVALID"
    );
}
fn rules() -> Rules {
    Rules {
        files: BTreeMap::from([(FILE.into(), "# Local verification\n/artifacts/\n".into())]),
    }
}

#[test]
fn upload_accepts_missing_or_empty_gitignore_without_requiring_a_git_repository() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "nested/.gitignore", b"*.tmp\n");
    ignore::require_upload(dir.path()).unwrap();
    for content in [
        "",
        " \t\r\n",
        "# notes\n",
        "!keep.txt\n",
        "# notes\r\n!keep\r\n",
        "\u{feff}# notes\n",
        "/\n",
    ] {
        put(dir.path(), FILE, content.as_bytes());
        ignore::require_upload(dir.path()).unwrap();
    }
    for content in [
        "/artifacts/\n",
        "*.tmp\r\n!keep.tmp\r\n",
        "\\#literal\n",
        "\\!literal\n",
        " #literal\n",
        "\u{feff}*.tmp\r\n",
    ] {
        put(dir.path(), FILE, content.as_bytes());
        ignore::require_upload(dir.path()).unwrap();
    }
    assert!(!dir.path().join(".git").exists());
    for content in [
        vec![0xff],
        b"*.tmp\0".to_vec(),
        vec![b'a'; ignore::MAX_BYTES as usize + 1],
    ] {
        put(dir.path(), FILE, &content);
        assert!(matches!(
            ignore::require_upload(dir.path())
                .unwrap_err()
                .code
                .as_str(),
            "IGNORE_INVALID" | "IGNORE_LIMIT"
        ));
    }
    std::fs::remove_file(dir.path().join(FILE)).unwrap();
    std::fs::create_dir(dir.path().join(FILE)).unwrap();
    assert_eq!(
        ignore::require_upload(dir.path()).unwrap_err().code,
        "IGNORE_INVALID"
    );
    #[cfg(unix)]
    {
        std::fs::remove_dir(dir.path().join(FILE)).unwrap();
        std::os::unix::fs::symlink("nested/.gitignore", dir.path().join(FILE)).unwrap();
        assert_eq!(
            ignore::require_upload(dir.path()).unwrap_err().code,
            "IGNORE_INVALID"
        );
    }
}

#[test]
fn frozen_upload_checks_rule_hashes_manifest_scope_and_excluded_source_only() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let rules = rules();
    rules.write(root).unwrap();
    put(root, "index.html", b"game");
    let source = scan_scoped(root, &build(), false, &BTreeSet::new(), &rules).unwrap();
    let mut manifest = json!({"sourceIgnore":{"version":1,"gitignores":rules.files,"excludedPaths":[]},
        "files":source.iter().map(|f| json!({"kind":"source","path":f.path,"sha256":f.sha256,"size":f.size})).collect::<Vec<_>>()});
    // Exported playable assets are separate from the source exclusion list.
    manifest["files"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"playable","path":"artifacts/runtime.js"}));
    ignore::validate_upload(root, &build(), &BTreeSet::new(), &manifest, None).unwrap();
    for defect in [
        "missing-rule-entry",
        "hash",
        "source-hash",
        "scope",
        "excluded",
        "duplicate",
        "legacy",
        "excluded-path",
        "missing-exclusions",
    ] {
        let mut invalid = manifest.clone();
        match defect {
            "missing-rule-entry" => {
                invalid["files"].as_array_mut().unwrap().remove(0);
            }
            "hash" => invalid["files"][0]["sha256"] = json!("changed"),
            "source-hash" => invalid["files"][1]["sha256"] = json!("changed"),
            "excluded-path" => invalid["sourceIgnore"]["excludedPaths"] = json!(["index.html"]),
            "missing-exclusions" => {
                invalid["sourceIgnore"]
                    .as_object_mut()
                    .unwrap()
                    .remove("excludedPaths");
            }
            "scope" => invalid["sourceIgnore"]["gitignores"][FILE] = json!("other/\n"),
            "excluded" => invalid["files"]
                .as_array_mut()
                .unwrap()
                .push(json!({"kind":"source","path":"artifacts/recording.webm"})),
            "duplicate" => {
                let file = invalid["files"][0].clone();
                invalid["files"].as_array_mut().unwrap().push(file);
            }
            "legacy" => {
                invalid.as_object_mut().unwrap().remove("sourceIgnore");
            }
            _ => unreachable!(),
        }
        let error =
            ignore::validate_upload(root, &build(), &BTreeSet::new(), &invalid, None).unwrap_err();
        assert!(error.message.contains("取消本轮任务"), "{defect}");
    }
    put(root, FILE, b"changed/\n");
    assert!(ignore::validate_upload(root, &build(), &BTreeSet::new(), &manifest, None).is_err());
}

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn upload_scope_cannot_confirm_empty_or_deleted_rules_or_resume_changed_local_rules() {
    for action in ["push", "upload"] {
        let temp = tempfile::tempdir().unwrap();
        let (sync, _, root, dir, mut state) = super::push_tests::fixture(temp.path());
        let router = if action == "upload" {
            sync.help_router()
        } else {
            sync
        };
        state.action = action.into();
        put(&root, "artifacts/recording.webm", b"");
        std::fs::File::options()
            .write(true)
            .open(root.join("artifacts/recording.webm"))
            .unwrap()
            .set_len(project::MAX_FILE + 1)
            .unwrap();
        assert!(!router.prepare_scope(&root, &dir, &mut state).await.unwrap());
        state.phase = "scope".into();
        for choice in ["manual", "cloud"] {
            let revision = state.scope.as_ref().unwrap().revision.clone();
            router.confirm_scope(&root, &dir, &mut state,
                &json!({"revision":revision,"choice":choice,"path":FILE,"content":"# comments only\n"})).await.unwrap();
            let revision = state.scope.as_ref().unwrap().revision.clone();
            let error = router
                .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
                .await
                .unwrap_err();
            assert_eq!(
                error.code,
                if choice == "manual" {
                    "GITIGNORE_EMPTY"
                } else {
                    "GITIGNORE_REQUIRED"
                }
            );
            assert!(!state.scope.as_ref().unwrap().confirmed);
        }
        let revision = state.scope.as_ref().unwrap().revision.clone();
        router
            .confirm_scope(
                &root,
                &dir,
                &mut state,
                &json!({"revision":revision,"choice":"local","path":FILE}),
            )
            .await
            .unwrap();
        let revision = state.scope.as_ref().unwrap().revision.clone();
        router
            .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
            .await
            .unwrap();
        put(&root, FILE, b"different/\n");
        assert_eq!(
            router
                .workflow(&root, &dir, &mut state, true)
                .await
                .unwrap_err()
                .code,
            "IGNORE_CHANGED"
        );
        std::fs::remove_file(root.join(FILE)).unwrap();
        assert_eq!(
            router
                .workflow(&root, &dir, &mut state, true)
                .await
                .unwrap_err()
                .code,
            "GITIGNORE_REQUIRED"
        );
    }
}

#[test]
fn discovers_active_nested_rules_without_touching_the_users_git_index() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, FILE, b"/artifacts/\n*.tmp\n");
    put(root, "assets/.gitignore", b"!hero.tmp\n");
    put(root, "assets/hero.tmp", b"source");
    put(root, "assets/discard.tmp", b"cache");
    put(root, "artifacts/.gitignore", b"invalid\0ignored rule");
    put(root, "artifacts/history.mp4", b"kept locally");
    assert!(!root.join(".git").exists());
    let expected = Rules::read(root).unwrap();
    assert_eq!(expected.files.len(), 2);
    assert!(!root.join(".git").exists());
    for args in [
        vec!["init", "--quiet"],
        vec!["add", "-f", "artifacts/history.mp4"],
    ] {
        assert!(cadre_process::command("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    put(root, ".git/info/exclude", b"assets/hero.tmp\n");
    let index = std::fs::read(root.join(".git/index")).unwrap();
    assert_eq!(Rules::read(root).unwrap(), expected);
    let files = scan(root, &build(), false, &BTreeSet::new()).unwrap();
    assert_eq!(
        files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        [FILE, "assets/.gitignore", "assets/hero.tmp"]
    );
    assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(
        std::fs::read(root.join("artifacts/history.mp4")).unwrap(),
        b"kept locally"
    );
}

#[test]
fn parent_exclusion_preserves_local_nested_rules_during_writeback() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user");
    let before = dir.path().join("before");
    let after = dir.path().join("after");
    for root in [&user, &before] {
        put(root, "artifacts/.gitignore", b"*.tmp\n");
        put(root, "index.html", b"base");
    }
    rules().write(&after).unwrap();
    put(&after, "index.html", b"cloud");
    apply_scoped(
        &user,
        &before,
        &after,
        &dir.path().join("op"),
        &build(),
        &BTreeSet::new(),
        &rules(),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(user.join("artifacts/.gitignore")).unwrap(),
        b"*.tmp\n"
    );
    assert_eq!(Rules::read(&user).unwrap(), rules());
}

#[test]
fn choosing_a_source_directory_retains_previously_resolved_nested_rules() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let merged = dir.path().join("merged");
    put(&source, "assets/.gitignore", b"old.tmp\n");
    put(&source, "assets/hero.png", b"selected asset");
    let rules = Rules {
        files: BTreeMap::from([("assets/.gitignore".into(), "resolved.tmp\n".into())]),
    };
    rules.write(&merged).unwrap();
    choose_tree_scoped(
        &merged,
        &source,
        "assets",
        &build(),
        &BTreeSet::new(),
        &rules,
    )
    .unwrap();
    assert_eq!(Rules::read(&merged).unwrap(), rules);
    assert_eq!(
        std::fs::read(merged.join("assets/hero.png")).unwrap(),
        b"selected asset"
    );
}

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[test]
fn ignore_prunes_large_tracked_artifacts_before_reading_or_counting() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "index.html", b"game");
    put(root, "assets/artifacts/hero.png", b"actual asset");
    put(root, "artifacts/recording.webm", b"");
    std::fs::OpenOptions::new()
        .write(true)
        .open(root.join("artifacts/recording.webm"))
        .unwrap()
        .set_len(MAX_TOTAL + 1)
        .unwrap();
    assert_eq!(
        scan(root, &build(), false, &BTreeSet::new())
            .unwrap_err()
            .code,
        "PROJECT_FILE_TOO_LARGE"
    );
    rules().write(root).unwrap();
    let files = scan(
        root,
        &build(),
        false,
        &BTreeSet::from(["artifacts/recording.webm".into()]),
    )
    .unwrap();
    assert_eq!(
        files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        [FILE, "assets/artifacts/hero.png", "index.html"]
    );
    assert!(
        scan(root, &build(), true, &BTreeSet::new()).is_err(),
        "playable rules remain independent"
    );
}

#[test]
fn gitignore_syntax_nested_rules_and_control_files() {
    let rules = Rules {
        files: BTreeMap::from([
            (FILE.into(), "# comment\n/artifacts/\n*.tmp\n!keep.tmp\n**/cache/\n\\#draft\n\\!draft\nspace\\ \n.gitignore\ngear-zero.build.json\n".into()),
            ("assets/.gitignore".into(), "!hero.tmp\nkeep.tmp\n".into()),
        ]),
    };
    let mut matcher = ignore::Matcher::new(&rules).unwrap();
    for path in [
        "artifacts/a.png",
        "x.tmp",
        "assets/keep.tmp",
        "a/cache/data",
        "#draft",
        "!draft",
        "space ",
    ] {
        assert!(matcher.excludes(path, false).unwrap(), "{path}");
    }
    for path in [
        "assets/artifacts/hero.png",
        "keep.tmp",
        "assets/hero.tmp",
        FILE,
        "assets/.gitignore",
        CONFIG,
    ] {
        assert!(!matcher.excludes(path, false).unwrap(), "{path}");
    }
    for path in [
        "/tmp/.gitignore",
        "../.gitignore",
        "a/../.gitignore",
        "a//.gitignore",
        "a\\.gitignore",
        ".git/.gitignore",
        CONFIG,
    ] {
        assert!(
            Rules {
                files: BTreeMap::from([(path.into(), "*.tmp".into())])
            }
            .validate()
            .is_err(),
            "{path}"
        );
    }
    assert!(Rules {
        files: BTreeMap::from([(FILE.into(), " ".repeat(16385))])
    }
    .validate()
    .is_err());
    assert!(Rules {
        files: BTreeMap::from([
            ("Assets/.gitignore".into(), String::new()),
            ("assets/nested/.gitignore".into(), String::new())
        ])
    }
    .validate()
    .is_err());
}

#[test]
fn scoped_merge_and_apply_preserve_excluded_local_bytes_across_rounds() {
    let dir = tempfile::tempdir().unwrap();
    let (base, user, local, cloud, merged, op) = (
        dir.path().join("base"),
        dir.path().join("user"),
        dir.path().join("local"),
        dir.path().join("cloud"),
        dir.path().join("merged"),
        dir.path().join("op"),
    );
    for root in [&base, &user, &cloud] {
        put(root, "game.js", b"base");
        put(root, "artifacts/recording.webm", b"old tracked recording");
    }
    rules().write(&user).unwrap();
    put(
        &user,
        "artifacts/recording.webm",
        b"local recording never delete",
    );
    put(&cloud, "game.js", b"cloud edit");
    let tracked = BTreeSet::from(["artifacts/recording.webm".into()]);
    copy_snapshot(
        &user,
        &local,
        &scan_scoped(&user, &build(), false, &tracked, &rules()).unwrap(),
    )
    .unwrap();
    assert!(
        merge_scoped(&base, &local, &cloud, &merged, &build(), &tracked, &rules())
            .unwrap()
            .is_empty()
    );
    put(
        &user,
        "artifacts/new.mp4",
        b"recorded while sync was running",
    );
    apply_scoped(&user, &local, &merged, &op, &build(), &tracked, &rules()).unwrap();
    assert_eq!(std::fs::read(user.join("game.js")).unwrap(), b"cloud edit");
    assert_eq!(
        std::fs::read(user.join("artifacts/recording.webm")).unwrap(),
        b"local recording never delete"
    );
    assert!(user.join("artifacts/new.mp4").exists());
    assert!(!merged.join("artifacts").exists());
    let after = scan(&user, &build(), false, &tracked).unwrap();
    put(&user, "artifacts/more.mp4", b"another recording");
    assert_eq!(scan(&user, &build(), false, &tracked).unwrap(), after);
}

#[test]
fn reentering_paths_and_source_edits_preserve_real_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base");
    let local = dir.path().join("local");
    let cloud = dir.path().join("cloud");
    for root in [&base, &local, &cloud] {
        put(root, "game.js", b"base\n");
    }
    rules().write(&base).unwrap();
    put(&local, "game.js", b"local\n");
    put(&cloud, "game.js", b"cloud\n");
    put(&local, "artifacts/shared.txt", b"local kept file\n");
    put(&cloud, "artifacts/shared.txt", b"cloud new file\n");
    let conflicts = merge_scoped(
        &base,
        &local,
        &cloud,
        &dir.path().join("merged"),
        &build(),
        &BTreeSet::new(),
        &Rules::default(),
    )
    .unwrap();
    assert_eq!(conflicts, ["artifacts/shared.txt", "game.js"]);
    assert_eq!(
        ignore::reconcile(
            &Rules::default(),
            &rules(),
            &Rules {
                files: BTreeMap::from([(FILE.into(), "screenshots/\n".into())])
            }
        )
        .1,
        [FILE]
    );
}

#[test]
fn changed_rule_file_requires_a_new_operation() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("local");
    let user = dir.path().join("user");
    let merged = dir.path().join("merged");
    for root in [&local, &user, &merged] {
        put(root, "index.html", b"game");
        rules().write(root).unwrap();
    }
    put(&user, FILE, b"screenshots/\n");
    assert_eq!(
        apply_scoped(
            &user,
            &local,
            &merged,
            &dir.path().join("op"),
            &build(),
            &BTreeSet::new(),
            &rules()
        )
        .unwrap_err()
        .code,
        "LOCAL_CHANGED"
    );
}

#[cfg(unix)]
#[test]
fn inaccessible_excluded_directories_return_an_explicit_lower_bound() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "index.html", b"source");
    put(dir.path(), "node_modules/unreadable/cache.bin", b"cache");
    let excluded = dir.path().join("node_modules/unreadable");
    std::fs::set_permissions(&excluded, std::fs::Permissions::from_mode(0o000)).unwrap();
    let result = ignore::stats(dir.path(), &Rules::default(), &build(), &BTreeSet::new());
    std::fs::set_permissions(&excluded, std::fs::Permissions::from_mode(0o700)).unwrap();
    let stats = result.unwrap();
    assert_eq!(stats["truncated"], true);
    assert_eq!(stats["unreadable"], true);
    assert_eq!(
        scan(dir.path(), &build(), false, &BTreeSet::new())
            .unwrap()
            .len(),
        1
    );
}
