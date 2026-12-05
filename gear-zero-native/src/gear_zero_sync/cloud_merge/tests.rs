use super::*;
use crate::plugins::ServicePlugin;
use cadre_archive::{ArchiveError, HttpResponse};
const SERVER: &str = "http://127.0.0.1:8082";
const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
struct NoSessions;
impl crate::asset_studio::SessionWorkspaces for NoSessions {
    fn cwd_of(&self, _: &str) -> Option<String> {
        None
    }
}
type ReadHook = Box<dyn FnOnce() + Send>;
struct Cloud {
    after_game: Mutex<Option<ReadHook>>,
    head: Mutex<String>,
    role: Mutex<String>,
    calls: Mutex<Vec<HttpRequest>>,
    base: BTreeMap<String, Vec<u8>>,
    cloud: BTreeMap<String, Vec<u8>>,
}
impl Cloud {
    fn snapshot(&self, base: bool) -> Value {
        let files = if base { &self.base } else { &self.cloud };
        let prefix = if base { "base" } else { "head" };
        json!({"head":if base{BASE}else{HEAD},"scopeVersion":1,"files":files.iter().enumerate().map(|(index,(path,bytes))|json!({"path":path,"size":bytes.len(),"sha256":project::digest(bytes),"mode":"100644","fileId":format!("{prefix}_{index}")})).collect::<Vec<_>>()})
    }
}
#[async_trait::async_trait]
impl HttpTransport for Cloud {
    async fn send(&self, request: HttpRequest) -> std::result::Result<HttpResponse, ArchiveError> {
        let path = request
            .url
            .strip_prefix(&format!("{SERVER}/api/desktop"))
            .unwrap();
        self.calls.lock().unwrap().push(request.clone());
        if let Some(file) = path.strip_prefix("/games/game/files/") {
            let (file, offset) = file.split_once("?offset=").unwrap();
            assert_eq!(offset, "0");
            let (side, index) = file.split_once('_').unwrap();
            let files = if side == "base" {
                &self.base
            } else {
                &self.cloud
            };
            return Ok(HttpResponse {
                status: 200,
                body: files.values().nth(index.parse().unwrap()).unwrap().clone(),
            });
        }
        let value = match (request.method, path) {
            ("GET", "/me") => json!({"id":"owner","capabilities":{"sourceIgnoreVersion":1}}),
            ("GET", "/games/game") => {
                let value = json!({"gameId":"game","role":*self.role.lock().unwrap(),"head":*self.head.lock().unwrap(),"busy":false});
                if let Some(hook) = self.after_game.lock().unwrap().take() {
                    hook();
                }
                value
            }
            ("GET", route) if route.starts_with("/games/game/source?") => {
                assert!(route.contains(&format!("commitId={BASE}")));
                self.snapshot(true)
            }
            ("POST", "/games/game/source") => {
                let body: Value = serde_json::from_slice(request.body.as_ref().unwrap()).unwrap();
                assert_eq!(body["commitId"], HEAD);
                self.snapshot(false)
            }
            _ => panic!("unexpected {} {path}", request.method),
        };
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&value).unwrap(),
        })
    }
}
fn fixture(temp: &Path) -> (Router, Arc<Cloud>, PathBuf, PathBuf, State) {
    let root = temp.join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let base: BTreeMap<String, Vec<u8>> = [
        ("game.js".into(), b"one\ntwo\nthree\nfour\nfive\n".to_vec()),
        ("references/design.png".into(), b"reference".to_vec()),
    ]
    .into();
    let cloud_files: BTreeMap<String, Vec<u8>> = [
        ("game.js".into(), b"one\ntwo\nthree\nfour\ncloud\n".to_vec()),
        ("new.txt".into(), b"new".to_vec()),
    ]
    .into();
    for (name, bytes) in &base {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    std::fs::write(root.join("game.js"), b"local\ntwo\nthree\nfour\nfive\n").unwrap();
    let cloud = Arc::new(Cloud {
        after_game: Mutex::new(None),
        head: Mutex::new(HEAD.into()),
        role: Mutex::new("owner".into()),
        calls: Mutex::new(vec![]),
        base,
        cloud: cloud_files,
    });
    let granted = root.to_string_lossy().into_owned();
    let authorizer = StudioAuthorizer::new(
        Arc::new(NoSessions),
        Arc::new(cadre_fs::FsAuthorizer::new(
            cadre_fs::FsRootSources::new()
                .projects(move || vec![cadre_fs::RootSource::new("merge", granted.clone())])
                .build(),
            Arc::new(|_| Some(Role::Owner)),
        )),
    );
    let mut router = Router::new(authorizer, temp.join("daemon"));
    Arc::get_mut(&mut router.0).unwrap().http = cloud.clone();
    router
        .put_secret(SERVER, "token", Some("merge-test-token".into()))
        .unwrap();
    router.set_enabled(true);
    let mut state = State::new(&root, SERVER.into());
    state.account_id = Some("owner".into());
    state.binding = Some(json!({"gameId":"game","title":"Garden"}));
    state.head = Some(BASE.into());
    state.action = "merge".into();
    state.operation = Some("aabbcc".into());
    state.ignore_supported = true;
    state.build = project::Build {
        kind: "static".into(),
        output_dir: ".".into(),
    };
    state.scope = Some(scope::Scope {
        revision: "scope".into(),
        rules: ignore::Rules::default(),
        local: ignore::Rules::default(),
        cloud: ignore::Rules::default(),
        base: ignore::Rules::default(),
        conflict: false,
        rule_conflicts: vec![],
        confirmed: true,
        excluded_paths: vec![],
        added_paths: vec![],
        head: Some(HEAD.into()),
    });
    let dir = router.dir(&root, SERVER);
    let op = operation_dir(&dir, &state).unwrap();
    save(
        &op.join("source-metadata.json"),
        &json!({"head":HEAD,"gitignores":{},"paths":["game.js","new.txt"]}),
    )
    .unwrap();
    save(&dir.join("state.json"), &state).unwrap();
    (router, cloud, root, dir, state)
}
fn approval(state: &State) -> Value {
    let review = state.cloud_merge.as_ref().unwrap();
    json!({"operationId":review.operation_id,"revision":review.revision})
}

#[tokio::test]
async fn preparation_is_read_only_then_explicit_apply_and_undo_restore_both_local_bytes_and_source_base(
) {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    let before = std::fs::read(root.join("game.js")).unwrap();
    router
        .prepare_cloud_merge(&root, &dir, &mut state, false)
        .await
        .unwrap();
    assert_eq!(state.phase, "merge-review");
    assert_eq!(std::fs::read(root.join("game.js")).unwrap(), before);
    assert!(!root.join("new.txt").exists());
    let params = approval(&state);
    router
        .finish_cloud_merge(&root, &dir, &mut state, &params, false)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(root.join("game.js")).unwrap(),
        b"local\ntwo\nthree\nfour\ncloud\n"
    );
    assert_eq!(std::fs::read(root.join("new.txt")).unwrap(), b"new");
    assert_eq!(
        std::fs::read(root.join("references/design.png")).unwrap(),
        b"reference"
    );
    assert_eq!(state.head.as_deref(), Some(HEAD));
    router
        .finish_cloud_merge(&root, &dir, &mut state, &params, true)
        .await
        .unwrap();
    assert_eq!(std::fs::read(root.join("game.js")).unwrap(), before);
    assert!(!root.join("new.txt").exists());
    assert_eq!(state.head.as_deref(), Some(BASE));
    assert!(router
        .finish_cloud_merge(&root, &dir, &mut state, &params, true)
        .await
        .is_err());
    assert!(cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|request| request.method == "GET" || request.url.ends_with("/source")));
}

#[tokio::test]
async fn late_local_cloud_permission_credential_and_review_changes_refuse_application() {
    for change in [
        "local",
        "cloud",
        "role",
        "credential",
        "revision",
        "snapshot",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (router, cloud, root, dir, mut state) = fixture(temp.path());
        router
            .prepare_cloud_merge(&root, &dir, &mut state, false)
            .await
            .unwrap();
        let mut params = approval(&state);
        match change {
            "local" => std::fs::write(root.join("game.js"), b"late edit").unwrap(),
            "cloud" => {
                *cloud.head.lock().unwrap() = "cccccccccccccccccccccccccccccccccccccccc".into()
            }
            "role" => *cloud.role.lock().unwrap() = "viewer".into(),
            "credential" => router
                .put_secret(SERVER, "token", Some("other-token".into()))
                .unwrap(),
            "revision" => params["revision"] = json!("stale"),
            "snapshot" => std::fs::write(
                operation_dir(&dir, &state).unwrap().join("merged/game.js"),
                b"tampered",
            )
            .unwrap(),
            _ => unreachable!(),
        }
        assert!(
            router
                .finish_cloud_merge(&root, &dir, &mut state, &params, false)
                .await
                .is_err(),
            "{change}"
        );
        assert!(!root.join("new.txt").exists(), "{change}");
    }
}

#[tokio::test]
async fn undo_never_overwrites_edits_made_after_application() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _, root, dir, mut state) = fixture(temp.path());
    router
        .prepare_cloud_merge(&root, &dir, &mut state, false)
        .await
        .unwrap();
    let params = approval(&state);
    router
        .finish_cloud_merge(&root, &dir, &mut state, &params, false)
        .await
        .unwrap();
    std::fs::write(root.join("new.txt"), b"later work").unwrap();
    assert!(router
        .finish_cloud_merge(&root, &dir, &mut state, &params, true)
        .await
        .is_err());
    assert_eq!(std::fs::read(root.join("new.txt")).unwrap(), b"later work");
}

#[tokio::test]
async fn completed_file_write_and_metadata_crashes_recover_without_replaying_files() {
    for undo in [false, true] {
        for finalized_record in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (router, _, root, dir, mut state) = fixture(temp.path());
            let scope = state.scope.as_mut().unwrap();
            scope
                .rules
                .files
                .insert(".gitignore".into(), "private.txt\n".into());
            scope
                .local
                .files
                .insert(".gitignore".into(), "# local\n".into());
            scope.local.write(&root).unwrap();
            router
                .prepare_cloud_merge(&root, &dir, &mut state, false)
                .await
                .unwrap();
            let params = approval(&state);
            let reviewed: State = load(&dir.join("state.json")).unwrap();
            router
                .finish_cloud_merge(&root, &dir, &mut state, &params, false)
                .await
                .unwrap();
            let applied: State = load(&dir.join("state.json")).unwrap();
            if undo {
                router
                    .finish_cloud_merge(&root, &dir, &mut state, &params, true)
                    .await
                    .unwrap();
            }
            let op = operation_dir(&dir, &state).unwrap();
            let mut record: Record = load(&record_path(&op)).unwrap();
            if !finalized_record {
                record.review.phase = if undo { "undoing" } else { "applying" }.into();
                persist(&op, &record).unwrap();
            }
            // Simulate death after final file write and before state.json completion.
            state = if undo { applied } else { reviewed };
            state.cloud_merge.as_mut().unwrap().phase =
                if undo { "undoing" } else { "applying" }.into();
            save(&dir.join("state.json"), &state).unwrap();
            assert!(pending(&dir, &state));
            assert!(recover(&root, &dir, &mut state).unwrap());
            assert!(!pending(&dir, &state));
            assert_eq!(state.head.as_deref(), Some(if undo { BASE } else { HEAD }));
            assert_eq!(
                state.cloud_merge.as_ref().unwrap().phase,
                if undo { "undone" } else { "applied" }
            );
            assert_eq!(
                std::fs::read(root.join("game.js")).unwrap(),
                if undo {
                    b"local\ntwo\nthree\nfour\nfive\n".as_slice()
                } else {
                    b"local\ntwo\nthree\nfour\ncloud\n".as_slice()
                }
            );
        }
    }
}

#[tokio::test]
async fn partial_journal_recovery_restores_original_basis_and_requires_a_new_apply() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _, root, dir, mut state) = fixture(temp.path());
    router
        .prepare_cloud_merge(&root, &dir, &mut state, false)
        .await
        .unwrap();
    let op = operation_dir(&dir, &state).unwrap();
    let mut record: Record = load(&record_path(&op)).unwrap();
    record.review.phase = "applying".into();
    persist(&op, &record).unwrap();
    state.cloud_merge = Some(record.review.clone());
    std::fs::write(
        root.join("game.js"),
        std::fs::read(op.join("merged/game.js")).unwrap(),
    )
    .unwrap();
    save(
        &op.join("apply.json"),
        &json!({"before":record.local_files,"after":record.result_files,"applied":["game.js"]}),
    )
    .unwrap();
    assert!(recover(&root, &dir, &mut state).unwrap());
    assert_eq!(state.head.as_deref(), Some(BASE));
    assert_eq!(state.phase, "merge-review");
    assert_eq!(
        std::fs::read(root.join("game.js")).unwrap(),
        b"local\ntwo\nthree\nfour\nfive\n"
    );
    assert!(!op.join("apply.json").exists());
    router
        .finish_cloud_merge(
            &root,
            &dir,
            &mut state,
            &approval(&load::<State>(&dir.join("state.json")).unwrap()),
            false,
        )
        .await
        .unwrap();
    assert_eq!(state.head.as_deref(), Some(HEAD));
}

#[tokio::test]
async fn selected_large_new_source_refuses_preparation_and_late_application() {
    for late in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (router, _, root, dir, mut state) = fixture(temp.path());
        if late {
            router
                .prepare_cloud_merge(&root, &dir, &mut state, false)
                .await
                .unwrap();
        }
        std::fs::File::create(root.join("huge.bin"))
            .unwrap()
            .set_len(256 * 1024 * 1024 + 1)
            .unwrap();
        let error = if late {
            let params = approval(&state);
            router
                .finish_cloud_merge(&root, &dir, &mut state, &params, false)
                .await
                .unwrap_err()
        } else {
            router
                .prepare_cloud_merge(&root, &dir, &mut state, false)
                .await
                .unwrap_err()
        };
        assert_eq!(error.code, "PROJECT_FILE_TOO_LARGE");
        assert!(!root.join("new.txt").exists());
    }
}

#[tokio::test]
async fn reviewed_exclusions_keep_local_files_and_rule_changes_are_undoable() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _, root, dir, mut state) = fixture(temp.path());
    std::fs::write(root.join("private.txt"), b"local private").unwrap();
    let scope = state.scope.as_mut().unwrap();
    scope
        .rules
        .files
        .insert(".gitignore".into(), "private.txt\n".into());
    scope
        .local
        .files
        .insert(".gitignore".into(), "# local\n".into());
    scope.local.write(&root).unwrap();
    router
        .prepare_cloud_merge(&root, &dir, &mut state, false)
        .await
        .unwrap();
    let params = approval(&state);
    router
        .finish_cloud_merge(&root, &dir, &mut state, &params, false)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(root.join("private.txt")).unwrap(),
        b"local private"
    );
    assert_eq!(
        std::fs::read(root.join(".gitignore")).unwrap(),
        b"private.txt\n"
    );
    router
        .finish_cloud_merge(&root, &dir, &mut state, &params, true)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(root.join(".gitignore")).unwrap(),
        b"# local\n"
    );
    assert_eq!(
        std::fs::read(root.join("private.txt")).unwrap(),
        b"local private"
    );
}

#[tokio::test]
async fn disabling_and_reenabling_during_authority_refresh_never_applies_an_old_generation() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    router
        .prepare_cloud_merge(&root, &dir, &mut state, false)
        .await
        .unwrap();
    let params = approval(&state);
    let changed = router.clone();
    *cloud.after_game.lock().unwrap() = Some(Box::new(move || {
        changed.set_enabled(false);
        changed.set_enabled(true);
    }));
    let error = router
        .finish_cloud_merge(&root, &dir, &mut state, &params, false)
        .await
        .unwrap_err();
    assert_eq!(error.code, "PLUGIN_DISABLED");
    assert!(!root.join("new.txt").exists());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn real_router_admits_sync_editor_apply_and_refuses_arcade_and_help() {
    struct Local;
    impl ReplyContext for Local {
        fn connection_id(&self) -> &str {
            "merge-owner"
        }
        fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
    }
    let temp = tempfile::tempdir().unwrap();
    let (router, _, root, dir, mut state) = fixture(temp.path());
    router
        .prepare_cloud_merge(&root, &dir, &mut state, false)
        .await
        .unwrap();
    let mut params = approval(&state);
    params["project"] = json!(".");
    params["environment"] = json!(SERVER);
    let mut call = PluginCall {
        r#type: PluginCall::TYPE.into(),
        plugin_id: PLUGIN_ID.into(),
        contribution_id: "cadre.gear-zero-sync.editor".into(),
        instance_id: None,
        request_id: None,
        method: "merge.apply".into(),
        context: cadre_protocol::generated::PluginContextRef {
            machine_id: "local".into(),
            session_id: None,
            workspace_path: Some(root.to_string_lossy().into_owned()),
        },
        params: Some(params),
    };
    call.contribution_id = "cadre.gear-zero-sync.arcade".into();
    assert!(router.authorize_method(&call).is_err());
    call.contribution_id = "cadre.gear-zero-sync.editor".into();
    let result = router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    assert_eq!(result["state"]["head"], HEAD);
    assert_eq!(std::fs::read(root.join("new.txt")).unwrap(), b"new");
    let help = router.help_router();
    call.plugin_id = HELP_PLUGIN_ID.into();
    call.contribution_id = "cadre.gear-zero-help.delivery".into();
    assert!(help.authorize_method(&call).is_err());
    call.method = "task.start".into();
    call.params = Some(json!({"action":"merge"}));
    state.binding.as_mut().unwrap()["helpRequestId"] = json!("help");
    assert!(help.authorize_action(&state, "merge").is_err());
}

#[tokio::test]
async fn reviewed_rule_deletion_is_applied_and_undo_restores_the_original_rule_file() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _, root, dir, mut state) = fixture(temp.path());
    state
        .scope
        .as_mut()
        .unwrap()
        .local
        .files
        .insert(".gitignore".into(), "# local\n".into());
    state.scope.as_ref().unwrap().local.write(&root).unwrap();
    router
        .prepare_cloud_merge(&root, &dir, &mut state, false)
        .await
        .unwrap();
    let params = approval(&state);
    router
        .finish_cloud_merge(&root, &dir, &mut state, &params, false)
        .await
        .unwrap();
    assert!(!root.join(".gitignore").exists());
    router
        .finish_cloud_merge(&root, &dir, &mut state, &params, true)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(root.join(".gitignore")).unwrap(),
        b"# local\n"
    );
}

#[tokio::test]
async fn conflict_choices_use_the_selected_snapshot_spelling_without_leaving_a_second_file() {
    for choice in ["local", "cloud"] {
        let temp = tempfile::tempdir().unwrap();
        let (router, _, root, dir, mut state) = fixture(temp.path());
        router
            .prepare_cloud_merge(&root, &dir, &mut state, false)
            .await
            .unwrap();
        let op = operation_dir(&dir, &state).unwrap();
        let mut record: Record = load(&record_path(&op)).unwrap();
        for name in ["local", "merged"] {
            std::fs::rename(
                op.join(name).join("game.js"),
                op.join(name).join("rename-tmp"),
            )
            .unwrap();
            std::fs::rename(
                op.join(name).join("rename-tmp"),
                op.join(name).join("Game.js"),
            )
            .unwrap();
        }
        record
            .local_files
            .iter_mut()
            .find(|file| file.path == "game.js")
            .unwrap()
            .path = "Game.js".into();
        record
            .result_files
            .iter_mut()
            .find(|file| file.path == "game.js")
            .unwrap()
            .path = "Game.js".into();
        persist(&op, &record).unwrap();
        assert_eq!(
            snapshot_path(&op, "cloud", "Game.js"),
            op.join("cloud/game.js")
        );
        choose(&dir, &state, "Game.js", choice).unwrap();
        let files = project::scan_scoped_strict(
            &op.join("merged"),
            &state.build,
            false,
            &record.managed_paths,
            &record.rules,
        )
        .unwrap();
        assert_eq!(
            files
                .iter()
                .filter(|file| file.path.to_lowercase() == "game.js")
                .count(),
            1
        );
        assert!(files.iter().any(|file| file.path
            == if choice == "local" {
                "Game.js"
            } else {
                "game.js"
            }));
        assert_eq!(
            std::fs::read(op.join("merged").join(if choice == "local" {
                "Game.js"
            } else {
                "game.js"
            }))
            .unwrap(),
            std::fs::read(op.join(choice).join(if choice == "local" {
                "Game.js"
            } else {
                "game.js"
            }))
            .unwrap()
        );
    }
}

#[tokio::test]
async fn unreadable_merge_record_fails_closed_without_falling_back_to_local_recovery() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _cloud, root, dir, mut state) = fixture(temp.path());
    router
        .prepare_cloud_merge(&root, &dir, &mut state, false)
        .await
        .unwrap();
    let params = approval(&state);
    router
        .finish_cloud_merge(&root, &dir, &mut state, &params, false)
        .await
        .unwrap();
    let op = operation_dir(&dir, &state).unwrap();
    let applied_bytes = std::fs::read(root.join("game.js")).unwrap();
    std::fs::write(op.join("apply.json"), b"{\"kind\":\"interrupted\"}").unwrap();
    std::fs::write(record_path(&op), b"{corrupt-json").unwrap();
    assert!(pending(&dir, &state));
    let err = recover(&root, &dir, &mut state).unwrap_err();
    assert_eq!(err.code, "STATE_READ");
    assert_eq!(std::fs::read(root.join("game.js")).unwrap(), applied_bytes);
    assert!(op.join("apply.json").exists());
}

#[tokio::test]
async fn undo_preserves_observed_cloud_head_distinct_from_restored_local_base() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _cloud, root, dir, mut state) = fixture(temp.path());
    router
        .prepare_cloud_merge(&root, &dir, &mut state, false)
        .await
        .unwrap();
    let params = approval(&state);
    router
        .finish_cloud_merge(&root, &dir, &mut state, &params, false)
        .await
        .unwrap();
    assert_eq!(state.head.as_deref(), Some(HEAD));
    assert_eq!(state.cloud_head.as_deref(), Some(HEAD));
    router
        .finish_cloud_merge(&root, &dir, &mut state, &params, true)
        .await
        .unwrap();
    assert_eq!(state.head.as_deref(), Some(BASE));
    assert_eq!(state.cloud_head.as_deref(), Some(HEAD));
}
