use super::*;
use cadre_archive::{ArchiveError, HttpResponse};
use std::collections::VecDeque;
use tokio::time::{Duration, Instant};

struct NoSessions;

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn incomplete_legacy_import_cannot_submit_complete_without_gitignore() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        dir.path(),
        vec![
            (200, json!({"status":"uploading"})),
            (
                200,
                json!({"status":"ready","versionId":"v1","head":"cloud_head"}),
            ),
        ],
    );
    save(&dir.path().join("aa/manifest.json"), &json!({"files":[]})).unwrap();
    std::fs::create_dir_all(dir.path().join("aa/merged")).unwrap();
    let error = router
        .finish_import(dir.path(), &mut state)
        .await
        .expect_err("legacy uploads need valid frozen rules before completion");
    assert_eq!(error.code, "GITIGNORE_REQUIRED");
    assert!(cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|(request, _)| request.starts_with("GET")));
}

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn resumed_uploads_check_frozen_rules_before_any_transfer_even_after_local_repair() {
    for action in ["push", "upload"] {
        for files_done in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (sync, mut state, cloud) =
                fixture(temp.path(), vec![(200, json!({"status":"uploading"}))]);
            let router = if action == "upload" {
                sync.help_router()
            } else {
                sync
            };
            state.action = action.into();
            let dir = temp.path().join("sync");
            let root = temp.path().join("project");
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join(ignore::FILE), "artifacts/\n").unwrap();
            let op = operation_dir(&dir, &state).unwrap();
            let manifest =
                json!({"mode":if action == "push" {"source"} else {"playable"},"files":[]});
            save(&op.join("manifest.json"), &manifest).unwrap();
            let original = std::fs::read(op.join("manifest.json")).unwrap();
            if files_done {
                state.upload_progress = Some(progress::FileProgress {
                    completed_files: 1,
                    total_files: 1,
                    ..Default::default()
                });
            }
            let error = router
                .workflow(&root, &dir, &mut state, true)
                .await
                .unwrap_err();
            assert_eq!(
                error.code, "GITIGNORE_REQUIRED",
                "{action}, files_done={files_done}"
            );
            assert!(error.message.contains("取消本轮任务"));
            assert!(cloud
                .calls
                .lock()
                .unwrap()
                .iter()
                .all(|(request, _)| request.starts_with("GET")));
            assert_eq!(std::fs::read(op.join("manifest.json")).unwrap(), original);
            assert_eq!(
                std::fs::read_to_string(root.join(ignore::FILE)).unwrap(),
                "artifacts/\n"
            );
        }
    }
}

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn invalid_frozen_upload_is_checked_before_creating_a_cloud_project() {
    let temp = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(temp.path(), vec![]);
    state.binding = None;
    state.server_job = None;
    let op = operation_dir(temp.path(), &state).unwrap();
    assert_eq!(
        router
            .transfer_manifest(
                temp.path(),
                temp.path(),
                &mut state,
                &op,
                json!({"files":[]})
            )
            .await
            .unwrap_err()
            .code,
        "GITIGNORE_REQUIRED"
    );
    assert!(cloud.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn complete_rechecks_ordinary_frozen_source_before_cloud_commit() {
    for action in ["push", "upload"] {
        let temp = tempfile::tempdir().unwrap();
        let (sync, mut state, cloud) =
            fixture(temp.path(), vec![(200, json!({"status":"uploading"}))]);
        let router = if action == "upload" {
            sync.help_router()
        } else {
            sync
        };
        state.action = action.into();
        let op = operation_dir(temp.path(), &state).unwrap();
        let mut manifest = frozen_upload(temp.path(), &state);
        manifest["mode"] = json!("playable");
        std::fs::create_dir_all(op.join("playable")).unwrap();
        std::fs::write(op.join("playable/index.html"), b"<h1>Game</h1>").unwrap();

        manifest["files"].as_array_mut().unwrap().push(json!({"kind":"source","path":"main.ts","sha256":project::digest(b"original"),"size":8}));
        save(&op.join("manifest.json"), &manifest).unwrap();
        std::fs::write(op.join("merged/main.ts"), b"original").unwrap();
        let mut receipt: Value = load(&op.join("screenshot.json")).unwrap();
        receipt["fingerprint"] = json!(screenshot::fingerprint(&manifest).unwrap());
        save(&op.join("screenshot.json"), &receipt).unwrap();
        workflow::require_playable_upload(&state, &manifest, &op).unwrap();
        screenshot::validate_receipt(&state, &op, &manifest).unwrap();
        ignore::validate_upload(
            &op.join("merged"),
            &state.build,
            &state.source_paths,
            &manifest,
            state.scope.as_ref(),
        )
        .unwrap();
        std::fs::write(op.join("merged/main.ts"), b"changed").unwrap();
        state.upload_progress = Some(progress::FileProgress {
            completed_files: 2,
            total_files: 2,
            ..Default::default()
        });
        let error = router
            .finish_import(temp.path(), &mut state)
            .await
            .unwrap_err();
        assert_eq!(error.code, "SNAPSHOT_CHANGED");
        assert!(cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(request, _)| request.starts_with("GET")));
    }
}

#[tokio::test]
async fn committed_legacy_source_finishes_without_requiring_new_local_rules() {
    let temp = tempfile::tempdir().unwrap();
    let ready = json!({"status":"ready","head":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"});
    let (router, mut state, cloud) = fixture(temp.path(), vec![(200, ready.clone()), (200, ready)]);
    state.action = "push".into();
    let op = operation_dir(temp.path(), &state).unwrap();
    std::fs::create_dir_all(op.join("merged")).unwrap();
    save(
        &op.join("manifest.json"),
        &json!({"mode":"source","files":[]}),
    )
    .unwrap();
    router
        .workflow(temp.path(), temp.path(), &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    assert!(cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|(request, _)| request.starts_with("GET")));
}

#[tokio::test(start_paused = true)]
async fn cloud_processing_legacy_import_remains_read_only_without_local_rules() {
    let temp = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        temp.path(),
        vec![
            (200, json!({"status":"queued"})),
            (200, json!({"status":"committing"})),
            (
                200,
                json!({"status":"ready","head":"cloud-head","versionId":"v1"}),
            ),
        ],
    );
    router.finish_import(temp.path(), &mut state).await.unwrap();
    assert_eq!(state.server_status.as_deref(), Some("ready"));
    assert_eq!(state.local_apply_status.as_deref(), Some("pending"));
    assert!(cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|(request, _)| request.starts_with("GET")));
    assert!(!temp.path().join(ignore::FILE).exists());
}
impl crate::asset_studio::SessionWorkspaces for NoSessions {
    fn cwd_of(&self, _: &str) -> Option<String> {
        None
    }
}
struct Cloud {
    replies: Mutex<VecDeque<(u16, Value)>>,
    calls: Mutex<Vec<(String, Instant)>>,
    cover_body: Mutex<Option<Value>>,
    delete_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    delete_entered: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl HttpTransport for Cloud {
    async fn send(&self, request: HttpRequest) -> std::result::Result<HttpResponse, ArchiveError> {
        if request.method == "PUT" && request.url.ends_with("/cover") {
            *self.cover_body.lock().unwrap() =
                Some(serde_json::from_slice(request.body.as_deref().unwrap()).unwrap());
        }
        self.calls.lock().unwrap().push((
            format!("{} {}", request.method, request.url),
            Instant::now(),
        ));
        let (status, value) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected cloud request");
        if request.method == "DELETE" {
            self.delete_entered.notify_one();
            let gate = self.delete_gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                gate.notified().await;
            }
        }
        Ok(HttpResponse {
            status,
            body: serde_json::to_vec(&value).unwrap(),
        })
    }
}
fn fixture(root: &Path, replies: Vec<(u16, Value)>) -> (Router, State, Arc<Cloud>) {
    let cloud = Arc::new(Cloud {
        replies: Mutex::new(replies.into()),
        calls: Mutex::new(vec![]),
        cover_body: Mutex::new(None),
        delete_gate: Mutex::new(None),
        delete_entered: tokio::sync::Notify::new(),
    });
    let granted = root.to_string_lossy().into_owned();
    let auth = StudioAuthorizer::new(
        Arc::new(NoSessions),
        Arc::new(cadre_fs::FsAuthorizer::new(
            cadre_fs::FsRootSources::new()
                .projects(move || vec![cadre_fs::RootSource::new("fixture", granted.clone())])
                .build(),
            Arc::new(|_| Some(Role::Owner)),
        )),
    );
    let mut router = Router::new(auth, root.join("daemon"));
    Arc::get_mut(&mut router.0).unwrap().http = cloud.clone();
    let mut state = State::new(root, "http://127.0.0.1:8082".into());
    router
        .put_secret(&state.server, "token", Some("fixture-token".into()))
        .unwrap();
    state.operation = Some("aa".into());
    state.server_job = Some("same_job".into());
    state.phase = "finalizing".into();
    state.head = Some("old_local_base".into());
    state.binding = Some(json!({"gameId":"game","roomPath":"/coop/game"}));
    (router, state, cloud)
}

fn frozen_upload(dir: &Path, state: &State) -> Value {
    let op = operation_dir(dir, state).unwrap();
    let root = op.join("merged");
    std::fs::create_dir_all(&root).unwrap();
    let content = "artifacts/\n";
    std::fs::write(root.join(ignore::FILE), content).unwrap();
    let mut manifest = json!({"mode":"playable","sourceIgnore":{"version":1,"gitignores":{".gitignore":content},"excludedPaths":[]},
        "files":[{"kind":"source","path":ignore::FILE,"size":content.len(),"sha256":project::digest(content.as_bytes())}]});
    std::fs::create_dir_all(op.join("playable")).unwrap();
    std::fs::write(op.join("playable/index.html"), b"<h1>Game</h1>").unwrap();
    manifest["files"].as_array_mut().unwrap().push(json!({"kind":"playable","path":"index.html","size":13,"sha256":project::digest(b"<h1>Game</h1>")}));
    screenshot_tests::certify(state, &op, &mut manifest);
    save(&op.join("manifest.json"), &manifest).unwrap();
    manifest
}

#[cfg(target_os = "macos")]
#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn project_inspection_reports_upload_blockers_and_start_rechecks_after_deletion() {
    use crate::plugins::ServicePlugin;
    struct Local;
    impl ReplyContext for Local {
        fn connection_id(&self) -> &str {
            "fixture-local"
        }
        fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
    }
    for help in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let root = workspace.join("game");
        std::fs::create_dir_all(&root).unwrap();
        // A workspace-level rule does not satisfy the selected project's requirement.
        std::fs::write(workspace.join(ignore::FILE), "artifacts/\n").unwrap();
        std::fs::File::create(root.join("recording.webm"))
            .unwrap()
            .set_len(project::MAX_FILE + 1)
            .unwrap();
        let (sync, _, cloud) = fixture(&workspace, vec![]);
        let router = if help { sync.help_router() } else { sync };
        let mut state = State::new(&root, "http://127.0.0.1:8082".into());
        if help {
            state.binding =
                Some(json!({"gameId":"game","helpRequestId":"help","roomPath":"/coop/game"}));
        }
        let dir = router.dir(&root, &state.server);
        save(&dir.join("state.json"), &state).unwrap();
        crate::paths::write_plugin_config(
            &router.0.state_dir,
            router.0.plugin_id,
            &BTreeMap::from([("server".into(), state.server.clone())]),
        )
        .unwrap();
        router.set_enabled(true);
        let mut call = PluginCall {
            r#type: PluginCall::TYPE.into(),
            plugin_id: router.0.plugin_id.into(),
            contribution_id: if help {
                "cadre.gear-zero-help.delivery"
            } else {
                "cadre.gear-zero-sync.editor"
            }
            .into(),
            instance_id: None,
            request_id: None,
            method: "project.configure".into(),
            context: cadre_protocol::generated::PluginContextRef {
                machine_id: "local".into(),
                session_id: None,
                workspace_path: Some(workspace.to_string_lossy().into()),
            },
            params: Some(
                json!({"project":"game","title":"Game","build":{"kind":"static","outputDir":"."}}),
            ),
        };
        let configured = router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap();
        assert_eq!(configured["uploadBlocker"]["code"], "GITIGNORE_REQUIRED");
        assert_eq!(configured["state"]["configured"], true);
        assert!(configured.get("files").is_none());
        call.method = "project.inspect".into();
        std::fs::write(root.join(ignore::FILE), "# notes\n!index.html\n").unwrap();
        let blocked = router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap();
        assert_eq!(blocked["uploadBlocker"]["code"], "GITIGNORE_EMPTY");
        assert!(blocked.get("files").is_none());
        assert!(
            cloud.calls.lock().unwrap().is_empty(),
            "blocked inspections do not enumerate source or contact cloud"
        );
        std::fs::write(root.join(ignore::FILE), "recording.webm\n").unwrap();
        if help {
            cloud
                .replies
                .lock()
                .unwrap()
                .push_back((200, json!({"head":null})));
        }
        let inspected = router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap();
        assert_eq!(inspected["uploadBlocker"], Value::Null);
        assert_eq!(inspected["files"].as_array().unwrap().len(), 1);
        assert_eq!(inspected["files"][0]["path"], ignore::FILE);
        std::fs::remove_file(root.join(ignore::FILE)).unwrap();
        cloud.replies.lock().unwrap().push_back((
            200,
            json!({"id":"owner","capabilities":{"sourcePush":true,"sourceIgnoreVersion":1}}),
        ));
        call.method = "task.start".into();
        call.params = Some(json!({"project":"game","action":if help {"upload"} else {"push"}}));
        assert_eq!(
            router
                .answer(&call, &Local, router.generation())
                .await
                .unwrap_err()
                .code,
            "GITIGNORE_REQUIRED"
        );
        assert!(cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(request, _)| request.starts_with("GET")));
        assert!(!root.join(ignore::FILE).exists());
        assert_eq!(
            std::fs::metadata(root.join("recording.webm"))
                .unwrap()
                .len(),
            project::MAX_FILE + 1
        );
    }
}

#[tokio::test]
async fn terminal_imports_do_not_keep_querying_the_cloud() {
    for status in ["failed", "cancelled", "ready"] {
        let dir = tempfile::tempdir().unwrap();
        let (router, mut state, cloud) = fixture(dir.path(), vec![]);
        state.server_status = Some(status.into());
        router.poll_import(dir.path(), &mut state).await.unwrap();
        assert!(cloud.calls.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn sync_and_help_do_not_show_an_old_version_when_ready_omits_the_new_version_id() {
    for action in ["push", "upload"] {
        for version in [Value::Null, json!("")] {
            let dir = tempfile::tempdir().unwrap();
            let (router, mut state, _) = fixture(
                dir.path(),
                vec![(
                    200,
                    json!({"status":"ready","head":"1234567890123456789012345678901234567890","versionId":version}),
                )],
            );
            state.action = action.into();
            state.binding = Some(json!({"gameId":"game","versionId":"old-version"}));
            save(
                &operation_dir(dir.path(), &state)
                    .unwrap()
                    .join("manifest.json"),
                &json!({"mode":"playable","files":[]}),
            )
            .unwrap();
            let error = router
                .check_import(dir.path(), &mut state)
                .await
                .unwrap_err();
            assert_eq!(error.code, "PLAYABLE_RESPONSE");
            assert_ne!(state.server_status.as_deref(), Some("ready"));
            assert_eq!(state.binding.as_ref().unwrap()["versionId"], "old-version");
            assert!(state.last_push.is_none());
        }
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn assistance_machine_scope_and_completion_check_the_account_and_uploaded_tree() {
    use crate::plugins::ServicePlugin;
    struct Local;
    impl ReplyContext for Local {
        fn connection_id(&self) -> &str {
            "fixture-local"
        }
        fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (router, mut state, cloud) = fixture(&root, vec![]);
    router.set_enabled(true);
    let server = router.server().unwrap();
    router
        .put_secret(&server, "token", Some("fixture-token".into()))
        .unwrap();
    let me = json!({"id":"owner","canAssistRooms":true,"capabilities":{"roomAssistance":true}});
    let router = router.help_router();
    router.set_enabled(true);
    crate::paths::write_plugin_config(
        &router.0.state_dir,
        HELP_PLUGIN_ID,
        &BTreeMap::from([("server".into(), server.clone())]),
    )
    .unwrap();
    let mut call = PluginCall {
        r#type: PluginCall::TYPE.into(),
        plugin_id: HELP_PLUGIN_ID.into(),
        contribution_id: "cadre.gear-zero-help.editor".into(),
        instance_id: None,
        request_id: None,
        method: "help.list".into(),
        context: cadre_protocol::generated::PluginContextRef {
            machine_id: "local".into(),
            session_id: None,
            workspace_path: None,
        },
        params: Some(
            json!({"server":server,"accountId":"owner","requestId":"help_1","summary":"Fixed jump"}),
        ),
    };
    cloud
        .replies
        .lock()
        .unwrap()
        .extend([(200, me.clone()), (200, json!({"items":[]}))]);
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap()["items"],
        json!([])
    );
    call.params.as_mut().unwrap()["accountId"] = json!("other");
    cloud.replies.lock().unwrap().push_back((200, me.clone()));
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "ACCOUNT_CHANGED"
    );
    call.params.as_mut().unwrap()["accountId"] = json!("owner");
    call.method = "help.complete".into();
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("index.html"), b"uploaded").unwrap();
    let dir = router.dir(&project, &server);
    std::fs::create_dir_all(dir.join("base")).unwrap();
    std::fs::write(dir.join("base/index.html"), b"uploaded").unwrap();
    save(
        &router.help_path(&server, "owner", "help_1"),
        &project.to_string_lossy(),
    )
    .unwrap();
    state.server = server;
    state.account_id = Some("owner".into());
    state.binding = Some(json!({"gameId":"game","helpRequestId":"help_1"}));
    state.phase = "ready".into();
    state.build = project::Build {
        kind: "static".into(),
        output_dir: ".".into(),
    };
    state.server_job = None;
    // Exercise the machine lobby's real recovery dispatch against an interrupted
    // initial download journal, before the project has a local cloud head.
    state.action = "download".into();
    state.head = None;
    state.recovery_required = true;
    let op = operation_dir(&dir, &state).unwrap();
    std::fs::create_dir_all(op.join("local")).unwrap();
    let after = project::scan(&project, &state.build, false, &state.source_paths).unwrap();
    save(
        &op.join("apply.json"),
        &json!({"before":[],"after":after,"applied":["index.html"]}),
    )
    .unwrap();
    save(&dir.join("state.json"), &state).unwrap();
    cloud.replies.lock().unwrap().push_back((200, me.clone()));
    call.method = "help.recover".into();
    let recovered = router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    assert_eq!(recovered["recovered"], true);
    assert_eq!(recovered["state"]["recoveryRequired"], false);
    assert!(!project.join("index.html").exists());
    assert!(!op.join("apply.json").exists());
    std::fs::write(project.join("index.html"), b"uploaded").unwrap();
    state.recovery_required = false;
    call.method = "help.complete".into();
    save(&dir.join("state.json"), &state).unwrap();
    cloud
        .replies
        .lock()
        .unwrap()
        .extend([(200, me.clone()), (200, me.clone())]);
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "HELP_DELIVERY_REQUIRED"
    );
    state.help_import_id = Some("import_1".into());
    save(&dir.join("state.json"), &state).unwrap();
    std::fs::write(project.join("index.html"), b"not uploaded").unwrap();
    cloud
        .replies
        .lock()
        .unwrap()
        .extend([(200, me.clone()), (200, me.clone())]);
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "HELP_LOCAL_CHANGES"
    );
    std::fs::write(project.join("index.html"), b"uploaded").unwrap();
    cloud.replies.lock().unwrap().extend([
        (200, me.clone()),
        (200, me),
        (200, json!({"status":"completed"})),
    ]);
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap()["status"],
        "completed"
    );
    assert_eq!(
        cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(url, _)| url.contains("/complete"))
            .count(),
        1
    );
}

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn frozen_legacy_upload_finishes_writeback_after_client_upgrade() {
    let temp = tempfile::tempdir().unwrap();
    let ready = json!({"status":"ready","versionId":"v1","head":"new-head"});
    let (router, mut state, cloud) = fixture(temp.path(), vec![(200, ready.clone()), (200, ready)]);
    let root = temp.path().join("project");
    let dir = temp.path().join("sync");
    let op = dir.join("aa");
    for (path, content) in [
        (&root, b"old".as_slice()),
        (&op.join("local"), b"old"),
        (&op.join("merged"), b"cloud edit"),
    ] {
        std::fs::create_dir_all(path.join("artifacts")).unwrap();
        std::fs::write(path.join(ignore::FILE), b"artifacts/\n").unwrap();
        std::fs::write(path.join("artifacts/file.txt"), content).unwrap();
    }
    state.action = "upload".into();
    state.ignore_supported = false;
    save(&op.join("prepared.json"), &json!({})).unwrap();
    save(&op.join("manifest.json"), &json!({"files":[]})).unwrap();
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    assert_eq!(state.head.as_deref(), Some("new-head"));
    assert!(state.scope.is_none());
    assert_eq!(
        std::fs::read(root.join("artifacts/file.txt")).unwrap(),
        b"cloud edit"
    );
    assert_eq!(cloud.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn failed_queries_preserve_task_phase_and_clock_rollback_cannot_delay_them() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        dir.path(),
        vec![(
            404,
            json!({"error":{"code":"import_not_found","message":"Not found"}}),
        )],
    );
    state.next_query_at = Some(progress::now_ms() + 3_600_000);
    router.poll_import(dir.path(), &mut state).await.unwrap();
    assert_eq!(cloud.calls.lock().unwrap().len(), 1);
    assert_eq!(state.phase, "finalizing");
    assert!(state.connection_error.is_some());
}

#[tokio::test]
async fn quota_errors_keep_the_actionable_server_message() {
    let dir = tempfile::tempdir().unwrap();
    let (router, state, _) = fixture(
        dir.path(),
        vec![(
            429,
            json!({"error":{"code":"too_many_imports","message":"Cancel or finish pending uploads first"}}),
        )],
    );
    let error = router
        .api(
            &state.server,
            "POST",
            "/games/game/imports",
            Some(json!({})),
            true,
        )
        .await
        .unwrap_err();
    assert_eq!(error.message, "Cancel or finish pending uploads first");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn resume_preserves_the_operations_protocol_after_a_server_upgrade() {
    use crate::plugins::ServicePlugin;
    struct Local;
    impl ReplyContext for Local {
        fn connection_id(&self) -> &str {
            "fixture-local"
        }
        fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join("project");
    std::fs::create_dir_all(&workspace).unwrap();
    let (router, mut state, _) = fixture(
        &root,
        vec![
            (
                200,
                json!({"id":"owner","capabilities":{"sourceIgnoreVersion":1}}),
            ),
            (
                200,
                json!({"id":"owner","capabilities":{"sourceIgnoreVersion":1}}),
            ),
        ],
    );
    state.server = router.server().unwrap();
    state.phase = "interrupted".into();
    state.action = "pull".into();
    state.configured = true;
    state.server_job = None;
    state.cloud_head = Some("pinned-cloud-head".into());
    let state_dir = router.dir(&workspace, &state.server);
    for (action, supported) in [("resume", false), ("pull", true)] {
        router.set_enabled(true);
        router
            .put_secret(&state.server, "token", Some("fixture-token".into()))
            .unwrap();
        let mut legacy = serde_json::to_value(&state).unwrap();
        legacy.as_object_mut().unwrap().remove("ignoreSupported");
        legacy.as_object_mut().unwrap().remove("scope");
        save(&state_dir.join("state.json"), &legacy).unwrap();
        let call = PluginCall {
            r#type: PluginCall::TYPE.into(),
            plugin_id: PLUGIN_ID.into(),
            contribution_id: "cadre.gear-zero-sync.editor".into(),
            instance_id: None,
            request_id: None,
            method: "task.start".into(),
            context: cadre_protocol::generated::PluginContextRef {
                machine_id: "local".into(),
                session_id: None,
                workspace_path: Some(workspace.to_string_lossy().into_owned()),
            },
            params: Some(json!({"project":".","action":action})),
        };
        let result = router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap();
        assert_eq!(result["state"]["ignoreSupported"], supported);
        assert_eq!(
            result["state"]["cloudHead"],
            if action == "resume" {
                json!("pinned-cloud-head")
            } else {
                Value::Null
            }
        );
        router.set_enabled(false);
        tokio::task::yield_now().await;
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn frozen_uploads_keep_config_while_unfrozen_terminal_tasks_allow_changes() {
    use crate::plugins::ServicePlugin;
    struct Local;
    impl ReplyContext for Local {
        fn connection_id(&self) -> &str {
            "fixture-local"
        }
        fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let workspace = root.join("project");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join(ignore::FILE), b"artifacts/\n").unwrap();
    let (router, mut state, cloud) = fixture(&root, vec![]);
    router.set_enabled(true);
    state.server = router.server().unwrap();
    router
        .put_secret(&state.server, "token", Some("fixture-token".into()))
        .unwrap();
    cloud.replies.lock().unwrap().extend([
        (
            200,
            json!({"id":"owner","capabilities":{"sourcePush":true}}),
        ),
        (
            200,
            json!({"id":"owner","capabilities":{"sourcePush":true}}),
        ),
    ]);
    state.phase = "interrupted".into();
    let state_dir = router.dir(&workspace, &state.server);
    let call = |method: &str| PluginCall {
        r#type: PluginCall::TYPE.into(),
        plugin_id: PLUGIN_ID.into(),
        contribution_id: "cadre.gear-zero-sync.editor".into(),
        instance_id: None,
        request_id: None,
        method: method.into(),
        context: cadre_protocol::generated::PluginContextRef {
            machine_id: "local".into(),
            session_id: None,
            workspace_path: Some(workspace.to_string_lossy().into_owned()),
        },
        params: Some(
            json!({"project":".","title":"Fixed config","build":{"kind":"static","outputDir":"."}}),
        ),
    };
    state.phase = "scope".into();
    for method in ["project.configure", "project.unbind"] {
        save(&state_dir.join("state.json"), &state).unwrap();
        assert_eq!(
            router
                .answer(&call(method), &Local, router.generation())
                .await
                .unwrap_err()
                .code,
            "SCOPE_PENDING"
        );
    }
    state.phase = "interrupted".into();
    let original_action = state.action.clone();
    for marker in ["frozen-source.json", "manifest.json", "prepared.json"] {
        state.action = "upload".into();
        let frozen = operation_dir(&state_dir, &state).unwrap().join(marker);
        assert!(!frozen.exists(), "the test must only remove its own marker");
        save(&frozen, &true).unwrap();
        for status in ["uploading", "failed", "cancelled", "ready"] {
            state.server_status = Some(status.into());
            save(&state_dir.join("state.json"), &state).unwrap();
            assert!(
                router
                    .state(&workspace, &state_dir, &state.server)
                    .unwrap()
                    .frozen_upload
            );
            for method in ["project.configure", "project.unbind", "project.bind"] {
                assert_eq!(
                    router
                        .answer(&call(method), &Local, router.generation())
                        .await
                        .unwrap_err()
                        .code,
                    "TASK_PENDING"
                );
            }
            for action in ["upload", "push", "pull"] {
                let mut start = call("task.start");
                start.params.as_mut().unwrap()["action"] = json!(action);
                assert_eq!(
                    router
                        .answer(&start, &Local, router.generation())
                        .await
                        .unwrap_err()
                        .code,
                    "TASK_PENDING"
                );
            }
        }
        std::fs::remove_file(frozen).unwrap();
    }
    let before_resume = state.clone();
    cloud.replies.lock().unwrap().extend([
        (
            200,
            json!({"id":"owner","capabilities":{"sourcePush":true}}),
        ),
        (
            200,
            json!({"id":"owner","capabilities":{"sourcePush":true}}),
        ),
    ]);
    let pending_manifest = operation_dir(&state_dir, &state)
        .unwrap()
        .join("manifest.json");
    save(&pending_manifest, &json!({"mode":"playable","files":[]})).unwrap();
    for action in ["resume", "recapture"] {
        state.action = "push".into();
        state.configured = true;
        state.server_job = None;
        state.server_status = None;
        save(&state_dir.join("state.json"), &state).unwrap();
        let mut start = call("task.start");
        start.params.as_mut().unwrap()["action"] = json!(action);
        let result = router
            .answer(&start, &Local, router.generation())
            .await
            .unwrap();
        assert_eq!(result["active"], true);
        assert_eq!(result["state"]["operation"], json!(state.operation));
        assert_eq!(result["state"]["frozenUpload"], true);
        router.set_enabled(false);
        tokio::task::yield_now().await;
        router.set_enabled(true);
    }
    std::fs::remove_file(pending_manifest).unwrap();
    state = before_resume;
    let legacy = operation_dir(&state_dir, &state)
        .unwrap()
        .join("manifest.json");
    assert!(!legacy.exists());
    save(&legacy, &json!({"mode":"source","files":[]})).unwrap();
    state.action = "push".into();
    state.server_status = Some("failed".into());
    save(&state_dir.join("state.json"), &state).unwrap();
    assert!(
        !router
            .state(&workspace, &state_dir, &state.server)
            .unwrap()
            .frozen_upload
    );
    router
        .answer(&call("project.configure"), &Local, router.generation())
        .await
        .unwrap();
    std::fs::remove_file(legacy).unwrap();
    state.action = original_action;
    for status in ["failed", "cancelled", "ready"] {
        state.server_status = Some(status.into());
        for method in ["project.configure", "project.unbind"] {
            save(&state_dir.join("state.json"), &state).unwrap();
            router
                .answer(&call(method), &Local, router.generation())
                .await
                .unwrap();
        }
    }
    for action in ["push", "pull"] {
        state.configured = true;
        state.server_status = Some("ready".into());
        state.local_apply_status = Some("pending".into());
        state.local_sync_result = Some(LocalSyncResult {
            operation_id: "aa".into(),
            action: "pull".into(),
            path: root.clone(),
            head: state.head.clone(),
            completed_at: 1,
            changes: project::LocalChanges::default(),
        });
        save(&state_dir.join("state.json"), &state).unwrap();
        let mut start = call("task.start");
        start.params.as_mut().unwrap()["action"] = json!(action);
        let result = router
            .answer(&start, &Local, router.generation())
            .await
            .unwrap();
        assert_eq!(result["active"], true);
        assert_eq!(result["state"]["serverJob"], Value::Null);
        assert_eq!(result["state"]["localSyncResult"], Value::Null);
        assert_eq!(result["state"]["localApplyStatus"], Value::Null);
        assert_eq!(result["state"]["error"], Value::Null);
        assert_eq!(result["state"]["head"], "old_local_base");
        assert_ne!(result["state"]["operation"], "aa");
        router.set_enabled(false);
        tokio::task::yield_now().await;
        router.set_enabled(true);
    }
    for action in ["upload", "pull", "download"] {
        state.action = action.into();
        state.server_status = (action == "upload").then(|| "ready".into());
        state.recovery_required = true;
        state.local_apply_status = Some("recovery_required".into());
        save(&state_dir.join("state.json"), &state).unwrap();
        save(
            &state_dir.join("aa/apply.json"),
            &json!({"before":[],"after":[],"applied":[]}),
        )
        .unwrap();
        let result = router
            .answer(&call("recover"), &Local, router.generation())
            .await
            .unwrap();
        assert_eq!(
            result["state"]["localApplyStatus"],
            if action == "upload" {
                json!("pending")
            } else {
                Value::Null
            }
        );
        assert_eq!(result["state"]["recoveryRequired"], false);
    }
    let calls = cloud.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert!(calls
        .iter()
        .all(|(request, _)| request == &format!("GET {}/api/desktop/me", state.server)));
}

#[tokio::test(start_paused = true)]
async fn retries_transient_queries_and_lost_complete_without_reuploading() {
    let dir = tempfile::tempdir().unwrap();
    let mut replies = vec![(503, json!({})); 4];
    replies.extend([
        (200, json!({"status":"uploading"})),
        (503, json!({})), // complete may have succeeded; the next request is GET
        (
            200,
            json!({"status":"ready","versionId":"v1","head":"cloud_head"}),
        ),
    ]);
    let (router, mut state, cloud) = fixture(dir.path(), replies);
    frozen_upload(dir.path(), &state);
    let result = router.finish_import(dir.path(), &mut state).await.unwrap();
    assert_eq!(result["versionId"], "v1");
    assert_eq!(state.head.as_deref(), Some("old_local_base"));
    assert_eq!(state.local_apply_status.as_deref(), Some("pending"));
    assert!(state.last_checked_at.is_some());
    assert!(state.connection_error.is_none());
    let calls = cloud.calls.lock().unwrap();
    for (i, seconds) in [3, 6, 12, 30].into_iter().enumerate() {
        assert_eq!(calls[i + 1].1 - calls[i].1, Duration::from_secs(seconds));
    }
    assert_eq!(
        calls
            .iter()
            .filter(|(path, _)| path.starts_with("POST"))
            .count(),
        1
    );
    assert!(calls.last().unwrap().0.starts_with("GET"));
    assert!(calls.iter().all(|(path, _)| !path.contains("/files/")));
}

#[tokio::test]
async fn rejected_cancel_keeps_the_original_local_watcher_alive() {
    let dir = tempfile::tempdir().unwrap();
    let (router, state, _) = fixture(
        dir.path(),
        vec![(409, json!({"error":{"code":"import_committing"}}))],
    );
    save(&dir.path().join("state.json"), &state).unwrap();
    let watcher = tokio::spawn(std::future::pending::<()>());
    router.0.tasks.lock().unwrap().insert(
        dir.path().to_owned(),
        ("aa".into(), watcher.abort_handle(), PLUGIN_ID),
    );
    let result = router
        .cancel_sync_task(dir.path(), dir.path(), &state.server)
        .await;
    assert_eq!(result.err().unwrap().code, "FINALIZING");
    tokio::task::yield_now().await;
    assert!(!watcher.is_finished());
    assert!(router.active(dir.path()));
    let saved: State = load(&dir.path().join("state.json")).unwrap();
    assert_eq!(saved.server_job, state.server_job);
    watcher.abort();
}

#[tokio::test]
async fn confirmed_failure_is_terminal_but_keeps_the_job_for_explicit_reupload() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        dir.path(),
        vec![(200, json!({"status":"failed","error":"Digest mismatch"}))],
    );
    assert_eq!(
        router
            .finish_import(dir.path(), &mut state)
            .await
            .err()
            .unwrap()
            .code,
        "IMPORT_FAILED"
    );
    assert_eq!(state.server_status.as_deref(), Some("failed"));
    assert_eq!(state.server_job.as_deref(), Some("same_job"));
    assert_eq!(cloud.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn rechecking_a_ready_version_preserves_the_local_recovery_error() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, _) = fixture(
        dir.path(),
        vec![(
            200,
            json!({"status":"ready","versionId":"v1","head":"cloud_head"}),
        )],
    );
    state.local_apply_status = Some("recovery_required".into());
    state.error = Some("本地磁盘写入失败".into());
    router.check_import(dir.path(), &mut state).await.unwrap();
    assert_eq!(
        state.local_apply_status.as_deref(),
        Some("recovery_required")
    );
    assert_eq!(state.error.as_deref(), Some("本地磁盘写入失败"));
    assert_eq!(state.head.as_deref(), Some("old_local_base"));
}

#[tokio::test]
async fn delayed_cancel_cannot_abort_or_clear_a_new_operation() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) =
        fixture(dir.path(), vec![(200, json!({"status":"cancelled"}))]);
    save(&dir.path().join("state.json"), &state).unwrap();
    let old = tokio::spawn(std::future::pending::<()>());
    router.0.tasks.lock().unwrap().insert(
        dir.path().to_owned(),
        ("aa".into(), old.abort_handle(), PLUGIN_ID),
    );
    let gate = Arc::new(tokio::sync::Notify::new());
    *cloud.delete_gate.lock().unwrap() = Some(gate.clone());
    let cancel_router = router.clone();
    let path = dir.path().to_owned();
    let server = state.server.clone();
    let cancel =
        tokio::spawn(async move { cancel_router.cancel_sync_task(&path, &path, &server).await });
    cloud.delete_entered.notified().await;
    old.abort();
    state.operation = Some("bb".into());
    state.server_job = Some("new_job".into());
    save(&dir.path().join("state.json"), &state).unwrap();
    let new = tokio::spawn(std::future::pending::<()>());
    router.0.tasks.lock().unwrap().insert(
        dir.path().to_owned(),
        ("bb".into(), new.abort_handle(), PLUGIN_ID),
    );
    gate.notify_one();
    let result = cancel.await.unwrap().unwrap();
    assert_eq!(result.server_job.as_deref(), Some("new_job"));
    assert_eq!(result.operation.as_deref(), Some("bb"));
    assert!(router.active(dir.path()));
    let saved: State = load(&dir.path().join("state.json")).unwrap();
    assert_eq!(saved.server_job, result.server_job);
    new.abort();
}

#[tokio::test]
async fn background_queries_share_persisted_backoff_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut replies = vec![(503, json!({})); 4];
    replies.push((200, json!({"status":"queued"})));
    let (router, mut state, cloud) = fixture(dir.path(), replies);
    for (index, seconds) in [3, 6, 12, 30].into_iter().enumerate() {
        state.next_query_at = None; // advance the persisted deadline without sleeping
        let before = progress::now_ms();
        router.poll_import(dir.path(), &mut state).await.unwrap();
        assert!(state.next_query_at.unwrap() >= before + seconds * 1000);
        state = load(&dir.path().join("state.json")).unwrap();
        router.poll_import(dir.path(), &mut state).await.unwrap();
        assert_eq!(cloud.calls.lock().unwrap().len(), index + 1);
        assert_eq!(state.server_job.as_deref(), Some("same_job"));
        assert_eq!(state.phase, "finalizing");
    }
    state.next_query_at = None;
    router.poll_import(dir.path(), &mut state).await.unwrap();
    assert_eq!(state.query_failures, 0);
    assert!(state.connection_error.is_none());
    assert!(state.last_checked_at.is_some());
}

#[tokio::test]
async fn ready_complete_response_finishes_without_an_extra_network_request() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        dir.path(),
        vec![
            (200, json!({"status":"uploading"})),
            (
                200,
                json!({"status":"ready","versionId":"v1","head":"cloud_head"}),
            ),
        ],
    );
    frozen_upload(dir.path(), &state);
    router.finish_import(dir.path(), &mut state).await.unwrap();
    assert_eq!(cloud.calls.lock().unwrap().len(), 2);
    assert_eq!(state.server_status.as_deref(), Some("ready"));
    assert_eq!(state.local_apply_status.as_deref(), Some("pending"));
}

#[tokio::test(start_paused = true)]
async fn completion_acceptance_is_saved_before_the_next_query() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        dir.path(),
        vec![
            (200, json!({"status":"uploading"})),
            (200, json!({"status":"queued"})),
        ],
    );
    let path = dir.path().to_owned();
    frozen_upload(dir.path(), &state);
    let follow = tokio::spawn(async move { router.finish_import(&path, &mut state).await });
    while cloud.calls.lock().unwrap().len() < 2 {
        tokio::task::yield_now().await;
    }
    let saved: State = load(&dir.path().join("state.json")).unwrap();
    assert_eq!(saved.server_status.as_deref(), Some("queued"));
    assert_eq!(saved.server_job.as_deref(), Some("same_job"));
    follow.abort();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn source_settings_survive_inspection_and_push_requires_server_capability() {
    use crate::plugins::ServicePlugin;
    struct Local;
    impl ReplyContext for Local {
        fn connection_id(&self) -> &str {
            "fixture-local"
        }
        fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(root.join("index.html"), "<title>Detected</title>").unwrap();
    std::fs::write(root.join(ignore::FILE), "daemon/\n").unwrap();
    let (router, _, cloud) = fixture(&root, vec![]);
    let server = "http://127.0.0.1:8082";
    crate::paths::write_plugin_config(
        &router.0.state_dir,
        PLUGIN_ID,
        &BTreeMap::from([("server".into(), server.into())]),
    )
    .unwrap();
    router.set_enabled(true);
    let mut call = PluginCall {
        r#type: PluginCall::TYPE.into(),
        plugin_id: PLUGIN_ID.into(),
        contribution_id: "cadre.gear-zero-sync.editor".into(),
        instance_id: None,
        request_id: None,
        method: "project.configure".into(),
        context: cadre_protocol::generated::PluginContextRef {
            machine_id: "local".into(),
            session_id: None,
            workspace_path: Some(root.to_string_lossy().into()),
        },
        params: Some(json!({"project":".","title":"My chosen name"})),
    };
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap()["state"]["configured"],
        true
    );
    call.method = "project.inspect".into();
    let reply = router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    assert_eq!(reply["state"]["configured"], true);
    assert_eq!(reply["state"]["title"], "My chosen name");
    assert_eq!(reply["state"]["presentation"]["title"], "My chosen name");
    assert_eq!(
        reply["state"]["presentation"]["localizedTitles"]["ja"],
        "My chosen name"
    );
    assert!(!root.join(project::CONFIG).exists());
    call.method = "task.start".into();
    call.params = Some(json!({"project":".","action":"push"}));
    cloud
        .replies
        .lock()
        .unwrap()
        .push_back((200, json!({"id":"owner","capabilities":{}})));
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "SERVER_UPDATE_REQUIRED"
    );
    assert_eq!(cloud.calls.lock().unwrap().len(), 1);
    call.params = Some(json!({"project":".","action":"download","helpRequestId":"forged"}));
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "HELP_PLUGIN_REQUIRED"
    );
    assert_eq!(cloud.calls.lock().unwrap().len(), 1);

    let path = router.dir(&root, server).join("state.json");
    let mut state: State = load(&path).unwrap();
    state.binding = Some(json!({"gameId":"game","title":"Unchanged title"}));
    state.last_push = Some(json!({"versionId":"v1"}));
    save(&path, &state).unwrap();
    let publication = json!({"uploadedVersion":{"id":"v1","number":1},"publishedVersion":null});
    cloud.replies.lock().unwrap().push_back((
        200,
        json!({
            "title":"Unchanged title", "versionId":"v2", "publication":publication
        }),
    ));
    call.method = "project.inspect".into();
    call.params = Some(json!({"project":"."}));
    let reply = router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    assert_eq!(reply["state"]["publication"], publication);
    assert!(cloud
        .calls
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .0
        .ends_with("/games/game?versionId=v1"));
    assert_eq!(
        load::<State>(&path).unwrap().publication,
        Some(publication.clone())
    );
    call.method = "task.poll".into();
    let polled = router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    assert_eq!(polled["state"]["publication"], publication);
}

#[tokio::test]
async fn playable_push_requires_version_before_recording_success() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, _) = fixture(
        dir.path(),
        vec![(
            200,
            json!({"status":"ready","head":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","versionId":null}),
        )],
    );
    state.action = "push".into();
    save(
        &operation_dir(dir.path(), &state)
            .unwrap()
            .join("manifest.json"),
        &json!({"mode":"playable","files":[]}),
    )
    .unwrap();
    let error = router
        .check_import(dir.path(), &mut state)
        .await
        .unwrap_err();
    assert_eq!(error.code, "PLAYABLE_RESPONSE");
    assert_ne!(state.server_status.as_deref(), Some("ready"));
    assert!(state.last_push.is_none());
    assert!(state.binding.as_ref().unwrap()["versionId"].is_null());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn empty_download_capability_and_cloud_name_settings_are_personal_only() {
    use crate::plugins::ServicePlugin;
    struct Local;
    impl ReplyContext for Local {
        fn connection_id(&self) -> &str {
            "fixture-local"
        }
        fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
    }
    for help in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let root = workspace.join("game");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("index.html"), b"game").unwrap();
        let (sync, _, _) = fixture(&workspace, vec![(200, json!({"id":"owner"}))]);
        let router = if help { sync.help_router() } else { sync };
        router.set_enabled(true);
        let server = router.server().unwrap();
        router
            .put_secret(&server, "token", Some("fixture-token".into()))
            .unwrap();
        let mut state = State::new(&root, server.clone());
        state.title = "Original title".into();
        state
            .presentation
            .as_mut()
            .unwrap()
            .rename(state.title.clone());
        state.binding = Some(if help {
            json!({"gameId":"game","helpRequestId":"help","roomPath":"/coop/game"})
        } else {
            json!({"gameId":"game","roomPath":"/coop/game"})
        });
        save(&router.dir(&root, &server).join("state.json"), &state).unwrap();
        let mut call = PluginCall {
            r#type: PluginCall::TYPE.into(),
            plugin_id: router.0.plugin_id.into(),
            contribution_id: if help {
                "cadre.gear-zero-help.delivery"
            } else {
                "cadre.gear-zero-sync.editor"
            }
            .into(),
            instance_id: None,
            request_id: None,
            method: "status".into(),
            context: cadre_protocol::generated::PluginContextRef {
                machine_id: "local".into(),
                session_id: None,
                workspace_path: Some(workspace.to_string_lossy().into()),
            },
            params: Some(
                json!({"project":"game","title":"Changed title","build":{"kind":"static","outputDir":"."}}),
            ),
        };
        assert_eq!(
            router
                .answer(&call, &Local, router.generation())
                .await
                .unwrap()["emptyDirectoryDownload"],
            !help
        );
        call.method = "project.configure".into();
        let result = router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap();
        assert_eq!(
            result["state"]["title"],
            if help {
                "Changed title"
            } else {
                "Original title"
            }
        );
        assert_eq!(
            result["state"]["presentation"]["title"],
            result["state"]["title"]
        );
        let mut legacy = serde_json::to_value(&state).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("emptyDirectoryDownload");
        assert!(
            !serde_json::from_value::<State>(legacy)
                .unwrap()
                .empty_directory_download
        );
    }
}

#[tokio::test]
async fn rejected_registration_after_lost_reply_can_cancel_without_discarding_snapshot() {
    for code in ["source_changed", "game_busy", "too_many_imports"] {
        let dir = tempfile::tempdir().unwrap();
        let rejection = (
            if code == "too_many_imports" { 429 } else { 409 },
            json!({"error":{"code":code,"message":"rejected"}}),
        );
        let (router, mut state, cloud) =
            fixture(dir.path(), vec![(503, json!({})), rejection.clone()]);
        state.server_job = None;
        state.binding = Some(json!({"gameId":"game"}));
        let original = frozen_upload(dir.path(), &state);
        let op = operation_dir(dir.path(), &state).unwrap();
        save(&op.join("registered.json"), &original).unwrap();
        assert_eq!(
            router
                .reconcile_registration(dir.path(), &mut state, &original, true)
                .await
                .unwrap_err()
                .code,
            "NETWORK"
        );
        assert!(op.join("registered.json").exists());
        assert_eq!(
            router
                .reconcile_registration(dir.path(), &mut state, &original, false)
                .await
                .unwrap_err()
                .code,
            code
        );
        assert!(!op.join("registered.json").exists());
        assert_eq!(state.upload_conflict, code == "source_changed");
        save(&dir.path().join("state.json"), &state).unwrap();
        let cancelled = router
            .cancel_sync_task(dir.path(), dir.path(), &state.server)
            .await
            .unwrap();
        assert_eq!(cancelled.phase, "cancelled");
        assert!(!cancelled.upload_conflict);
        assert_eq!(load::<Value>(&op.join("manifest.json")).unwrap(), original);
        assert_eq!(cloud.calls.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn registration_permissions_only_clear_a_known_first_attempt() {
    for first in [true, false] {
        for code in ["game_not_found", "forbidden", "operation_reused"] {
            let dir = tempfile::tempdir().unwrap();
            let (router, mut state, _) =
                fixture(dir.path(), vec![(403, json!({"error":{"code":code}}))]);
            state.server_job = None;
            state.binding = Some(json!({"gameId":"game"}));
            let original = frozen_upload(dir.path(), &state);
            let op = operation_dir(dir.path(), &state).unwrap();
            save(&op.join("registered.json"), &original).unwrap();
            assert!(router
                .reconcile_registration(dir.path(), &mut state, &original, first)
                .await
                .is_err());
            assert_eq!(
                op.join("registered.json").exists(),
                !first || code == "operation_reused"
            );
        }
    }
}

#[tokio::test]
async fn lost_create_cancel_refusal_preserves_the_original_watcher() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        dir.path(),
        vec![
            (200, json!({"id":"same_job","status":"committing"})),
            (409, json!({"error":{"code":"import_committing"}})),
        ],
    );
    state.server_job = None;
    state.binding = Some(json!({"gameId":"game"}));
    let original = frozen_upload(dir.path(), &state);
    save(
        &operation_dir(dir.path(), &state)
            .unwrap()
            .join("registered.json"),
        &original,
    )
    .unwrap();
    save(&dir.path().join("state.json"), &state).unwrap();
    let watcher = tokio::spawn(std::future::pending::<()>());
    router.0.tasks.lock().unwrap().insert(
        dir.path().to_owned(),
        ("aa".into(), watcher.abort_handle(), PLUGIN_ID),
    );
    assert_eq!(
        router
            .cancel_sync_task(dir.path(), dir.path(), &state.server)
            .await
            .err()
            .unwrap()
            .code,
        "FINALIZING"
    );
    tokio::task::yield_now().await;
    assert!(!watcher.is_finished());
    assert!(router.active(dir.path()));
    assert_eq!(cloud.calls.lock().unwrap().len(), 2);
    watcher.abort();
}

#[tokio::test]
async fn legacy_replacement_records_absent_import_and_keeps_recaptured_receipt_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        dir.path(),
        vec![(409, json!({"error":{"code":"game_busy"}}))],
    );
    state.server_job = None;
    state.server_status = None;
    let op = operation_dir(dir.path(), &state).unwrap();
    let mut original = frozen_upload(dir.path(), &state);
    original["operationId"] = json!("legacy-operation");
    original["files"]
        .as_array_mut()
        .unwrap()
        .retain(|f| f["kind"] != "reference");
    save(&op.join("manifest.json"), &original).unwrap();
    std::fs::remove_file(op.join("screenshot.json")).unwrap();
    *router.0.capture_result.lock().unwrap() = Some(Ok(screenshot_tests::frame()));
    let replacement = router
        .ensure_screenshot(dir.path(), &mut state, &op, original.clone(), false)
        .await
        .unwrap();
    assert_ne!(replacement["operationId"], original["operationId"]);
    assert!(state.server_job.is_none());
    assert!(!op.join("replace-import.json").exists());
    screenshot::validate_receipt(&state, &op, &replacement).unwrap();
    let mut restarted: State = load(&dir.path().join("state.json")).unwrap();
    *router.0.capture_result.lock().unwrap() = Some(Err("must reuse receipt".into()));
    assert_eq!(
        router
            .ensure_screenshot(dir.path(), &mut restarted, &op, replacement.clone(), false)
            .await
            .unwrap(),
        replacement
    );
    assert_eq!(cloud.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn retake_racing_submission_preserves_the_original_image_receipt_and_manifest() {
    for delete_race in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut replies = vec![
            (200, json!({"status":"uploading"})),
            (
                200,
                json!({"status":if delete_race {"uploading"} else {"queued"}}),
            ),
        ];
        if delete_race {
            replies.push((409, json!({"error":{"code":"import_committing"}})));
        }
        let (router, mut state, cloud) = fixture(dir.path(), replies);
        let op = operation_dir(dir.path(), &state).unwrap();
        let original = frozen_upload(dir.path(), &state);
        let bytes = std::fs::read(op.join("reference/promo/screenshot.png")).unwrap();
        let receipt: Value = load(&op.join("screenshot.json")).unwrap();
        let next = screenshot_tests::frame_with_seed(1);
        assert_ne!(project::digest(&next), receipt["sha256"]);
        *router.0.capture_result.lock().unwrap() = Some(Ok(next));
        assert_eq!(
            router
                .ensure_screenshot(dir.path(), &mut state, &op, original.clone(), true)
                .await
                .unwrap(),
            original
        );
        assert_eq!(
            std::fs::read(op.join("reference/promo/screenshot.png")).unwrap(),
            bytes
        );
        assert_eq!(load::<Value>(&op.join("screenshot.json")).unwrap(), receipt);
        assert_eq!(load::<Value>(&op.join("manifest.json")).unwrap(), original);
        assert_eq!(
            json!(state.screenshot.as_ref().unwrap().sha256),
            receipt["sha256"]
        );
        assert_eq!(
            state.server_status.as_deref(),
            Some(if delete_race { "committing" } else { "queued" })
        );
        assert!(!op.join("replace-import.json").exists());
        assert_eq!(
            cloud.calls.lock().unwrap().len(),
            if delete_race { 3 } else { 2 }
        );
    }
}

#[tokio::test]
async fn lost_create_cancel_after_restart_automatically_restarts_reconciliation() {
    let dir = tempfile::tempdir().unwrap();
    let mut replies = vec![
        (200, json!({"id":"same_job","status":"committing"})),
        (409, json!({"error":{"code":"import_committing"}})),
    ];
    replies.extend(vec![(200, json!({"status":"queued"})); 6]);
    let (router, mut state, cloud) = fixture(dir.path(), replies);
    router.0.enabled.store(true, Ordering::SeqCst);
    let root = dir.path().join("game");
    std::fs::create_dir_all(&root).unwrap();
    state.server_job = None;
    let original = frozen_upload(dir.path(), &state);
    save(
        &operation_dir(dir.path(), &state)
            .unwrap()
            .join("registered.json"),
        &original,
    )
    .unwrap();
    save(&dir.path().join("state.json"), &state).unwrap();
    assert!(!router.active(dir.path()));
    assert_eq!(
        router
            .cancel_sync_task(&root, dir.path(), &state.server)
            .await
            .err()
            .unwrap()
            .code,
        "FINALIZING"
    );
    let saved: State = load(&dir.path().join("state.json")).unwrap();
    assert_eq!(saved.server_job.as_deref(), Some("same_job"));
    assert_eq!(saved.phase, "finalizing");
    assert!(router.active(dir.path()));
    tokio::time::timeout(Duration::from_secs(1), async {
        while !cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(call, _)| call.starts_with("GET"))
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|(call, _)| call.starts_with("GET")));
    assert!(router.active(dir.path()));
    router
        .0
        .tasks
        .lock()
        .unwrap()
        .remove(dir.path())
        .unwrap()
        .1
        .abort();
}

#[tokio::test]
async fn lost_create_successful_cancel_does_not_register_or_delete_twice() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        dir.path(),
        vec![
            (200, json!({"id":"same_job","status":"uploading"})),
            (200, json!({"status":"cancelled"})),
        ],
    );
    state.server_job = None;
    let original = frozen_upload(dir.path(), &state);
    save(
        &operation_dir(dir.path(), &state)
            .unwrap()
            .join("registered.json"),
        &original,
    )
    .unwrap();
    save(&dir.path().join("state.json"), &state).unwrap();
    assert_eq!(
        router
            .cancel_sync_task(dir.path(), dir.path(), &state.server)
            .await
            .unwrap()
            .phase,
        "cancelled"
    );
    assert_eq!(cloud.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn absent_import_cancel_without_a_worker_only_reconciles_once() {
    for code in ["game_busy", "source_changed", "too_many_imports"] {
        let dir = tempfile::tempdir().unwrap();
        let (router, mut state, cloud) = fixture(
            dir.path(),
            vec![(
                if code == "too_many_imports" { 429 } else { 409 },
                json!({"error":{"code":code}}),
            )],
        );
        state.server_job = None;
        let original = frozen_upload(dir.path(), &state);
        save(
            &operation_dir(dir.path(), &state)
                .unwrap()
                .join("registered.json"),
            &original,
        )
        .unwrap();
        save(&dir.path().join("state.json"), &state).unwrap();
        assert_eq!(
            router
                .cancel_sync_task(dir.path(), dir.path(), &state.server)
                .await
                .unwrap()
                .phase,
            "cancelled"
        );
        assert_eq!(cloud.calls.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn retake_continues_after_lookup_proves_the_original_import_absent() {
    for code in ["game_busy", "too_many_imports"] {
        let dir = tempfile::tempdir().unwrap();
        let (router, mut state, cloud) = fixture(
            dir.path(),
            vec![(
                if code == "too_many_imports" { 429 } else { 409 },
                json!({"error":{"code":code}}),
            )],
        );
        state.server_job = None;
        state.server_status = None;
        let original = frozen_upload(dir.path(), &state);
        let op = operation_dir(dir.path(), &state).unwrap();
        save(&op.join("registered.json"), &original).unwrap();
        save(&op.join("screenshot-required.json"), &true).unwrap();
        let next = screenshot_tests::frame_with_seed(1);
        *router.0.capture_result.lock().unwrap() = Some(Ok(next.clone()));
        router.recapture(dir.path(), &mut state).await.unwrap();
        assert_eq!(state.phase, "screenshot-ready");
        assert_eq!(
            state.screenshot.as_ref().unwrap().sha256.as_deref(),
            Some(project::digest(&next).as_str())
        );
        assert!(state.server_job.is_none());
        assert_eq!(cloud.calls.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn late_cancel_network_failure_keeps_recovery_and_shows_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        dir.path(),
        vec![(200, json!({"status":"cancelled"})), (503, json!({}))],
    );
    save(&dir.path().join("state.json"), &state).unwrap();
    let old = tokio::spawn(std::future::pending::<()>());
    router.0.tasks.lock().unwrap().insert(
        dir.path().to_owned(),
        ("aa".into(), old.abort_handle(), PLUGIN_ID),
    );
    let gate = Arc::new(tokio::sync::Notify::new());
    *cloud.delete_gate.lock().unwrap() = Some(gate.clone());
    let worker = router.clone();
    let path = dir.path().to_owned();
    let server = state.server.clone();
    let cancel = tokio::spawn(async move { worker.cancel_sync_task(&path, &path, &server).await });
    cloud.delete_entered.notified().await;
    state.server_job = Some("late_job".into());
    save(&dir.path().join("state.json"), &state).unwrap();
    *cloud.delete_gate.lock().unwrap() = None;
    gate.notify_one();
    assert_eq!(cancel.await.unwrap().err().unwrap().code, "NETWORK");
    let saved: State = load(&dir.path().join("state.json")).unwrap();
    assert_eq!(saved.server_job.as_deref(), Some("late_job"));
    assert_eq!(saved.phase, "interrupted");
    assert!(saved.error.is_some());
    assert!(!router.active(dir.path()));
}

#[tokio::test]
async fn finished_worker_record_still_reconciles_a_create_that_lost_its_reply() {
    let dir = tempfile::tempdir().unwrap();
    let (router, mut state, cloud) = fixture(
        dir.path(),
        vec![
            (409, json!({"error":{"code":"game_busy"}})),
            (200, json!({"id":"late_job","status":"uploading"})),
            (200, json!({"status":"cancelled"})),
        ],
    );
    state.server_job = None;
    let original = frozen_upload(dir.path(), &state);
    save(
        &operation_dir(dir.path(), &state)
            .unwrap()
            .join("registered.json"),
        &original,
    )
    .unwrap();
    save(&dir.path().join("state.json"), &state).unwrap();
    let worker = tokio::spawn(async {});
    let handle = worker.abort_handle();
    worker.await.unwrap();
    assert!(handle.is_finished());
    router
        .0
        .tasks
        .lock()
        .unwrap()
        .insert(dir.path().to_owned(), ("aa".into(), handle, PLUGIN_ID));
    assert_eq!(
        router
            .cancel_sync_task(dir.path(), dir.path(), &state.server)
            .await
            .unwrap()
            .phase,
        "cancelled"
    );
    let calls = cloud.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls.last().unwrap().0.ends_with("/imports/late_job"));
    assert!(calls.last().unwrap().0.starts_with("DELETE"));
}

#[tokio::test]
async fn custom_cover_upload_preserves_full_payload_and_checks_account() {
    use crate::plugins::ServicePlugin;
    use base64::Engine;
    struct Local;
    impl ReplyContext for Local {
        fn connection_id(&self) -> &str {
            "fixture-local"
        }
        fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
    }
    let temp = tempfile::tempdir().unwrap();
    let (router, state, cloud) = fixture(
        temp.path(),
        vec![
            (200, json!({"id":"owner"})),
            (200, json!({"coverId":"new"})),
            (200, json!({"id":"different"})),
        ],
    );
    crate::paths::write_plugin_config(
        &router.0.state_dir,
        router.0.plugin_id,
        &BTreeMap::from([("server".into(), state.server.clone())]),
    )
    .unwrap();
    router.set_enabled(true);
    let mut call = PluginCall {
        r#type: PluginCall::TYPE.into(),
        plugin_id: router.0.plugin_id.into(),
        contribution_id: "cadre.gear-zero-sync.editor".into(),
        instance_id: None,
        request_id: None,
        method: "cover.upload".into(),
        context: cadre_protocol::generated::PluginContextRef {
            machine_id: "local".into(),
            session_id: None,
            workspace_path: Some(temp.path().to_string_lossy().into()),
        },
        params: Some(
            json!({"gameId":"game", "versionId":"v2", "expectedCoverId":"old",
            "contentBase64":"aW1hZ2U=", "expectedAccountId":"owner"}),
        ),
    };
    // Non-desktop OSes must reject before touching the cloud; macOS/Windows exercise the upload below.
    if !cfg!(any(target_os = "macos", windows)) {
        assert_eq!(
            router
                .answer(&call, &Local, router.generation())
                .await
                .unwrap_err()
                .code,
            "LOCAL_MAC_REQUIRED"
        );
        assert!(cloud.calls.lock().unwrap().is_empty());
        return;
    }
    let content = base64::engine::general_purpose::STANDARD.encode(vec![0; 8 * 1024 * 1024]);
    call.params.as_mut().unwrap()["contentBase64"] = json!(content);
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap()["coverId"],
        "new"
    );
    assert!(cloud.calls.lock().unwrap()[1]
        .0
        .ends_with("/games/game/cover"));
    assert!(cloud.calls.lock().unwrap()[1].0.starts_with("PUT "));
    assert!(
        cloud.cover_body.lock().unwrap().as_ref().unwrap()
            == &json!({"versionId":"v2", "expectedCoverId":"old", "contentBase64":content}),
        "cover request body must preserve the complete image and target"
    );
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "ACCOUNT_CHANGED"
    );
    for invalid in [
        Value::Null,
        json!(123),
        json!(""),
        json!("A".repeat(content.len() + 1)),
    ] {
        call.params.as_mut().unwrap()["contentBase64"] = invalid;
        assert_eq!(
            router
                .answer(&call, &Local, router.generation())
                .await
                .unwrap_err()
                .code,
            "COVER"
        );
    }
    call.params.as_mut().unwrap()["contentBase64"] = json!(content);
    call.params.as_mut().unwrap()["gameId"] = json!("../other");
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "GAME_ID"
    );
    call.plugin_id = HELP_PLUGIN_ID.into();
    call.contribution_id = "cadre.gear-zero-help.delivery".into();
    assert!(router.help_router().authorize_method(&call).is_err());
    assert_eq!(
        cloud.calls.lock().unwrap().len(),
        3,
        "account changes or invalid requests must not upload"
    );
}
