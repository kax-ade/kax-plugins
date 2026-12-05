use super::*;
use cadre_archive::{ArchiveError, HttpResponse};
use std::collections::VecDeque;
use tokio::time::Duration;

struct NoSessions;
impl crate::asset_studio::SessionWorkspaces for NoSessions {
    fn cwd_of(&self, _: &str) -> Option<String> {
        None
    }
}

struct Cloud {
    replies: Mutex<VecDeque<(u64, Value)>>,
    calls: Mutex<Vec<(HttpRequest, Duration)>>,
}
impl Cloud {
    async fn reply(
        &self,
        request: HttpRequest,
        timeout: Duration,
    ) -> std::result::Result<HttpResponse, ArchiveError> {
        self.calls.lock().unwrap().push((request, timeout));
        let (delay, value) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        tokio::time::timeout(timeout, async {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            Ok(HttpResponse {
                status: value["status"].as_u64().unwrap_or(200) as u16,
                body: serde_json::to_vec(&value).unwrap(),
            })
        })
        .await
        .map_err(|_| ArchiveError::Timeout)?
    }
}
#[async_trait::async_trait]
impl HttpTransport for Cloud {
    async fn send(&self, request: HttpRequest) -> std::result::Result<HttpResponse, ArchiveError> {
        self.reply(request, Duration::from_secs(30)).await
    }
    async fn send_with_timeout(
        &self,
        request: HttpRequest,
        timeout: Duration,
    ) -> std::result::Result<HttpResponse, ArchiveError> {
        self.reply(request, timeout).await
    }
}
fn fixture(root: &Path, replies: Vec<(u64, Value)>) -> (Router, State, Arc<Cloud>) {
    let cloud = Arc::new(Cloud {
        replies: Mutex::new(replies.into()),
        calls: Mutex::new(vec![]),
    });
    let auth = StudioAuthorizer::new(
        Arc::new(NoSessions),
        Arc::new(cadre_fs::FsAuthorizer::new(
            cadre_fs::FsRootSources::new().build(),
            Arc::new(|_| Some(Role::Owner)),
        )),
    );
    let mut router = Router::new(auth, root.join("daemon"));
    Arc::get_mut(&mut router.0).unwrap().http = cloud.clone();
    crate::plugins::ServicePlugin::set_enabled(&router, true);
    let state = State::new(root, "http://127.0.0.1:8082".into());
    router
        .put_secret(&state.server, "token", Some("never-in-diagnostics".into()))
        .unwrap();
    (router, state, cloud)
}

#[tokio::test]
async fn connection_failure_is_distinct_from_timeout_and_does_not_expose_transport_text() {
    struct Disconnected;
    #[async_trait::async_trait]
    impl HttpTransport for Disconnected {
        async fn send(&self, _: HttpRequest) -> std::result::Result<HttpResponse, ArchiveError> {
            Err(ArchiveError::Transport(
                "private URL and credential details".into(),
            ))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let (mut router, mut state, _) = fixture(dir.path(), vec![]);
    Arc::get_mut(&mut router.0).unwrap().http = Arc::new(Disconnected);
    let error = router
        .source_api(dir.path(), &mut state, "GET", "/games/game/source", None)
        .await
        .unwrap_err();
    assert_eq!(error.code, "NETWORK");
    assert!(error.message.contains("无法连接"));
    assert!(!error.message.contains("private URL"));
    assert_eq!(
        state.source_request.as_ref().unwrap().error_code.as_deref(),
        Some("NETWORK")
    );
}

#[tokio::test]
async fn cancelling_source_preparation_aborts_the_worker_without_local_or_cloud_writes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let dir = temp.path().join("sync");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("game.gd"), "local edit").unwrap();
    let (router, mut state, cloud) = fixture(temp.path(), vec![(125, json!({}))]);
    state.build = project::Build {
        kind: "static".into(),
        output_dir: ".".into(),
    };
    state.operation = Some("aa".into());
    state.binding = Some(json!({"gameId":"game"}));
    state.action = "pull".into();
    let server = state.server.clone();
    save(&dir.join("state.json"), &state).unwrap();
    router
        .spawn_workflow(
            root.clone(),
            dir.clone(),
            state,
            true,
            router.0.generation.load(Ordering::SeqCst),
        )
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while cloud.calls.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let state = router.cancel_sync_task(&root, &dir, &server).await.unwrap();
    assert_eq!(state.phase, "cancelled");
    let request = state.source_request.as_ref().unwrap();
    assert!(request.elapsed_ms.is_some());
    assert_eq!(request.error_code.as_deref(), Some("CANCELLED"));
    assert!(!router.active(&dir));
    assert_eq!(cloud.calls.lock().unwrap().len(), 1);
    assert!(state.server_job.is_none());
    assert_eq!(
        std::fs::read_to_string(root.join("game.gd")).unwrap(),
        "local edit"
    );
    assert!(!dir.join("aa/prepared.json").exists());
}

#[tokio::test(start_paused = true)]
async fn scope_metadata_review_can_cancel_or_timeout_without_losing_its_scope() {
    for cancel in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let dir = temp.path().join("sync");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".gitignore"), "assets/\n").unwrap();
        let (router, mut state, cloud) = fixture(temp.path(), vec![(125, json!({})); 3]);
        state.build = project::Build {
            kind: "static".into(),
            output_dir: ".".into(),
        };
        state.operation = Some("aa".into());
        state.binding = Some(json!({"gameId":"game"}));
        state.action = "pull".into();
        state.phase = "scope".into();
        let local = ignore::Rules::read(&root).unwrap();
        state.scope = Some(scope::Scope {
            revision: "first".into(),
            rules: local.clone(),
            local,
            cloud: ignore::Rules::default(),
            base: ignore::Rules::default(),
            conflict: false,
            rule_conflicts: vec![],
            confirmed: false,
            excluded_paths: vec!["assets/.gitignore".into()],
            added_paths: vec![],
            head: Some("pinned".into()),
        });
        state.source_request = Some(source::SourceRequest {
            stage: "snapshot".into(),
            started_at: 1,
            elapsed_ms: None,
            error_code: None,
            attempt: 1,
        });
        save(
            &dir.join("aa/source-metadata.json"),
            &json!({"paths":[".gitignore","assets/.gitignore"],"gitignores":{},"head":"pinned"}),
        )
        .unwrap();
        let server = state.server.clone();
        let before_scope = serde_json::to_value(&state.scope).unwrap();
        for phase in ["ready", "cancelled", "interrupted"] {
            let mut stale = state.clone();
            stale.phase = phase.into();
            stale.error = Some("original error".into());
            save(&dir.join("state.json"), &stale).unwrap();
            assert!(router
                .spawn_task(
                    root.clone(),
                    dir.clone(),
                    stale,
                    router.0.generation.load(Ordering::SeqCst),
                    SyncTask::ScopeReview(json!({"revision":"first"}))
                )
                .is_err());
            let unchanged: State = load(&dir.join("state.json")).unwrap();
            assert_eq!(unchanged.error.as_deref(), Some("original error"));
            assert!(!router.active(&dir));
        }
        let reply = router
            .spawn_task(
                root.clone(),
                dir.clone(),
                state,
                router.0.generation.load(Ordering::SeqCst),
                SyncTask::ScopeReview(
                    json!({"revision":"first","path":".gitignore","choice":"manual","content":""}),
                ),
            )
            .unwrap();
        assert_eq!(reply["active"], true);
        assert!(reply["state"]["sourceRequest"].is_null());
        tokio::time::timeout(Duration::from_secs(5), async {
            while cloud.calls.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let reading: State = load(&dir.join("state.json")).unwrap();
        assert_eq!(reading.source_request.as_ref().unwrap().stage, "metadata");
        assert!(router.active(&dir));
        if cancel {
            let cancelled = tokio::time::timeout(
                Duration::from_secs(2),
                router.cancel_sync_task(&root, &dir, &server),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(cancelled.phase, "cancelled");
            assert_eq!(
                cancelled.source_request.unwrap().error_code.as_deref(),
                Some("CANCELLED")
            );
        } else {
            tokio::time::advance(Duration::from_secs(121)).await;
            while router.active(&dir) {
                tokio::time::advance(Duration::from_secs(121)).await;
                tokio::task::yield_now().await;
            }
            let failed: State = load(&dir.join("state.json")).unwrap();
            assert_eq!(failed.phase, "scope");
            assert_eq!(serde_json::to_value(&failed.scope).unwrap(), before_scope);
            assert!(failed.error.unwrap().contains("超过 120 秒"));
            assert_eq!(
                failed.source_request.unwrap().error_code.as_deref(),
                Some("SOURCE_TIMEOUT")
            );
        }
        assert!(!router.active(&dir));
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            "assets/\n"
        );
        assert_eq!(
            cloud.calls.lock().unwrap().len(),
            if cancel { 1 } else { 3 }
        );
    }
}

#[tokio::test(start_paused = true)]
async fn transient_source_retry_keeps_the_operation_body_and_frozen_files() {
    let temp = tempfile::tempdir().unwrap();
    let body = json!({"commitId":"pinned", "metadataOnly":true, "rulePaths":[".gitignore"]});
    let (router, mut state, cloud) = fixture(
        temp.path(),
        vec![(125, json!({})), (1, json!({"head":"pinned"}))],
    );
    state.operation = Some("same-operation".into());
    let frozen = temp.path().join("same-operation/playable/index.html");
    std::fs::create_dir_all(frozen.parent().unwrap()).unwrap();
    std::fs::write(&frozen, "frozen game").unwrap();
    let result = router
        .source_api(
            temp.path(),
            &mut state,
            "POST",
            "/games/game/source",
            Some(body.clone()),
        )
        .await
        .unwrap();
    assert_eq!(result["head"], "pinned");
    assert_eq!(state.operation.as_deref(), Some("same-operation"));
    assert_eq!(state.source_request.unwrap().attempt, 2);
    assert_eq!(std::fs::read_to_string(frozen).unwrap(), "frozen game");
    let calls = cloud.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0.body, calls[1].0.body);
    assert_eq!(calls[0].0.url, calls[1].0.url);
}

#[tokio::test(start_paused = true)]
async fn access_and_conflict_errors_are_not_automatically_retried() {
    for code in ["forbidden", "source_changed"] {
        let temp = tempfile::tempdir().unwrap();
        let (router, mut state, cloud) = fixture(
            temp.path(),
            vec![(
                0,
                json!({"status":409,"error":{"code":code,"message":"stop"}}),
            )],
        );
        assert_eq!(
            router
                .source_api(temp.path(), &mut state, "GET", "/games/game/source", None)
                .await
                .unwrap_err()
                .code,
            code
        );
        assert_eq!(cloud.calls.lock().unwrap().len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn every_source_read_route_uses_the_long_deadline_and_records_its_stage() {
    for (method, path, body, stage) in [
        ("GET", "/games/game/source", None, "snapshot"),
        (
            "GET",
            "/games/game/source?scopeVersion=1&metadataOnly=true",
            None,
            "metadata",
        ),
        (
            "POST",
            "/games/game/source",
            Some(json!({"commitId":"pinned"})),
            "snapshot",
        ),
        (
            "POST",
            "/games/game/source",
            Some(json!({"metadataOnly":true})),
            "metadata",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (router, mut state, cloud) = fixture(dir.path(), vec![(35, json!({"head":"pinned"}))]);
        assert_eq!(
            router
                .source_api(dir.path(), &mut state, method, path, body)
                .await
                .unwrap()["head"],
            "pinned"
        );
        assert_eq!(cloud.calls.lock().unwrap()[0].1, Duration::from_secs(120));
        let request = state.source_request.as_ref().unwrap();
        assert_eq!(request.stage, stage);
        assert_eq!(request.elapsed_ms, Some(35000));
        assert!(request.error_code.is_none());
    }
    for (method, path) in [
        ("GET", "/games/game"),
        ("GET", "/games/game/source/file"),
        ("DELETE", "/games/game/source"),
        ("POST", "/imports"),
    ] {
        assert!(!source::is_snapshot_request(method, path));
    }
}

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test(start_paused = true)]
async fn timeout_keeps_the_879_file_scope_then_resumes_into_real_merge_conflicts() {
    for action in ["upload", "pull"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let dir = temp.path().join("sync");
        let op = dir.join("aa");
        std::fs::create_dir_all(root.join("artifacts")).unwrap();
        std::fs::create_dir_all(&op).unwrap();
        let head = "a".repeat(40);
        let excluded: Vec<_> = (0..805).map(|i| format!("artifacts/{i}.png")).collect();
        for path in &excluded {
            std::fs::write(root.join(path), "local artifact").unwrap();
        }
        let included: Vec<_> = (0..74).map(|i| format!("source-{i}.gd")).collect();
        for path in &included {
            std::fs::write(root.join(path), "local change").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "/artifacts/\n").unwrap();
        let content = serde_json::to_vec(&json!("cloud change")).unwrap();
        let files: Vec<_> = included.iter().map(|path| json!({"path":path,"size":content.len(),"sha256":project::digest(&content),"fileId":"file","mode":"100644"})).collect();
        let mut replies = vec![
            (125, json!({})),
            (35, json!({"head":head,"scopeVersion":1,"files":files})),
        ];
        replies.extend((0..74).map(|_| (0, json!("cloud change"))));
        let (router, mut state, cloud) = fixture(temp.path(), replies);
        state.build = project::Build {
            kind: "static".into(),
            output_dir: ".".into(),
        };
        state.action = action.into();
        state.operation = Some("aa".into());
        state.binding = Some(json!({"gameId":"game"}));
        state.ignore_supported = true;
        let rules = ignore::Rules {
            files: BTreeMap::from([(".gitignore".into(), "/artifacts/\n".into())]),
        };
        state.scope = Some(scope::Scope {
            revision: "approved".into(),
            rules: rules.clone(),
            local: rules,
            cloud: Default::default(),
            base: Default::default(),
            conflict: false,
            rule_conflicts: vec![],
            confirmed: true,
            excluded_paths: excluded.clone(),
            added_paths: vec![],
            head: Some(head.clone()),
        });
        let paths: Vec<_> = excluded.iter().chain(included.iter()).collect();
        assert_eq!(paths.len(), 879);
        save(
            &op.join("source-metadata.json"),
            &json!({"head":head,"gitignores":{},"paths":paths}),
        )
        .unwrap();
        let before = serde_json::to_value(&state.scope).unwrap();
        let error = router
            .help_router()
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap_err();
        assert_eq!(error.code, "SOURCE_TIMEOUT");
        assert_eq!(error.message, "读取云端源码超过 120 秒，可继续重试。");
        let mut restored: State = load(&dir.join("state.json")).unwrap();
        assert_eq!(
            restored.source_request.as_ref().unwrap().elapsed_ms,
            Some(120000)
        );
        assert_eq!(
            restored
                .source_request
                .as_ref()
                .unwrap()
                .error_code
                .as_deref(),
            Some("SOURCE_TIMEOUT")
        );
        assert_eq!(serde_json::to_value(&restored.scope).unwrap(), before);
        assert!(!op.join("prepared.json").exists());
        router
            .help_router()
            .workflow(&root, &dir, &mut restored, true)
            .await
            .unwrap();
        assert_eq!(restored.phase, "conflicts");
        assert_eq!(restored.conflicts.len(), 74);
        assert_eq!(restored.operation.as_deref(), Some("aa"));
        assert!(restored.server_job.is_none());
        assert_eq!(
            router
                .help_router()
                .workflow(&root, &dir, &mut restored, true)
                .await
                .unwrap_err()
                .code,
            "CONFLICTS"
        );
        for path in &included {
            assert_eq!(
                std::fs::read_to_string(root.join(path)).unwrap(),
                "local change"
            );
        }
        for path in &excluded {
            assert_eq!(
                std::fs::read_to_string(root.join(path)).unwrap(),
                "local artifact"
            );
        }
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            "/artifacts/\n"
        );
        assert!(!serde_json::to_string(&restored.source_request)
            .unwrap()
            .contains("never-in-diagnostics"));
        let calls = cloud.calls.lock().unwrap();
        assert_eq!(calls.len(), 76);
        for (request, timeout) in &calls[..2] {
            assert!(request.url.ends_with("/source"));
            assert_eq!(*timeout, Duration::from_secs(120));
            let body: Value = serde_json::from_slice(request.body.as_ref().unwrap()).unwrap();
            assert_eq!(body["commitId"], head);
            assert_eq!(
                body["sourceIgnore"]["excludedPaths"]
                    .as_array()
                    .unwrap()
                    .len(),
                805
            );
        }
        assert!(calls
            .iter()
            .all(|(request, _)| !request.url.contains("/imports")));
    }
}
