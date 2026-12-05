use super::*;
use crate::plugins::ServicePlugin;
use cadre_archive::{ArchiveError, HttpResponse};

const SERVER: &str = "http://127.0.0.1:8082";
struct NoSessions;
impl crate::asset_studio::SessionWorkspaces for NoSessions {
    fn cwd_of(&self, _: &str) -> Option<String> {
        None
    }
}
struct Cloud {
    snapshot: Value,
    files: BTreeMap<String, Vec<u8>>,
    calls: Mutex<Vec<String>>,
    fail_once: AtomicBool,
    corrupt: bool,
    supports_ignore: AtomicBool,
    pause_detail: AtomicBool,
    pause_file: AtomicBool,
    file_started: tokio::sync::Notify,
    file_release: tokio::sync::Notify,
    detail_started: tokio::sync::Notify,
    detail_release: tokio::sync::Notify,
    assistance: AtomicBool,
}
#[async_trait::async_trait]
impl HttpTransport for Cloud {
    async fn send(&self, request: HttpRequest) -> std::result::Result<HttpResponse, ArchiveError> {
        assert!(
            request.method == "GET"
                || request.method == "POST"
                    && request.url.split('?').next().unwrap().ends_with("/source"),
            "download must never upload or publish"
        );
        self.calls.lock().unwrap().push(request.url.clone());
        if request.url.contains("/files/") && self.pause_file.swap(false, Ordering::SeqCst) {
            self.file_started.notify_one();
            self.file_release.notified().await;
        }
        let scoped_path = request
            .url
            .strip_prefix(&format!("{SERVER}/api/desktop"))
            .unwrap();
        let help = self.assistance.load(Ordering::SeqCst);
        if help && scoped_path != "/me" && !scoped_path.starts_with("/help-requests/") {
            assert!(
                scoped_path.contains("helpRequestId=help_1"),
                "unscoped helper download: {scoped_path}"
            );
        }
        let path = if help {
            scoped_path
                .replace("?helpRequestId=help_1", "")
                .replace("&helpRequestId=help_1", "")
        } else {
            scoped_path.to_owned()
        };
        let value = match path.as_str() {
            "/me" => {
                json!({"id":"owner","capabilities":{"roomAssistance":help,"sourceIgnoreVersion":if self.supports_ignore.load(Ordering::SeqCst) {1} else {0}}})
            }
            "/help-requests/help_1" => {
                json!({"status":"claimed","helperId":"owner","gameId":"game_native"})
            }
            "/help-requests/help_1/attachments/file_end?offset=134217728" => {
                return Ok(HttpResponse {
                    status: 200,
                    body: vec![1],
                });
            }
            "/help-requests/help_1/attachments/file_empty?offset=134217728" => {
                return Ok(HttpResponse {
                    status: 200,
                    body: vec![],
                });
            }
            "/games/game_native" => {
                if self.pause_detail.load(Ordering::SeqCst) {
                    self.detail_started.notify_one();
                    self.detail_release.notified().await;
                }
                let mut value = json!({"gameId":"game_native","title":"云端游戏","role":"owner","busy":false,"hasSource":true,"roomPath":"/coop/castle_native","head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"});
                if help {
                    value["role"] = json!("helper");
                    value["helpRequestId"] = json!("help_1");
                }
                value
            }
            "/games/game_native/source?scopeVersion=1&metadataOnly=true" => {
                let files = self.snapshot["files"].as_array().unwrap();
                let gitignores: BTreeMap<_, _> = files
                    .iter()
                    .filter(|f| ignore::is_rule_file(f["path"].as_str().unwrap()))
                    .map(|f| {
                        (
                            f["path"].as_str().unwrap().to_owned(),
                            String::from_utf8(self.files[f["fileId"].as_str().unwrap()].clone())
                                .unwrap(),
                        )
                    })
                    .collect();
                let active = ignore::Rules { files: gitignores }.normalized().unwrap();
                json!({"head":self.snapshot["head"],"scopeVersion":1,"gitignores":active.files,"paths":files.iter().map(|f|f["path"].clone()).collect::<Vec<_>>()})
            }
            "/games/game_native/source" => {
                let mut snapshot = self.snapshot.clone();
                if request.method == "POST" {
                    let payload: Value =
                        serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                    assert_eq!(payload["commitId"], snapshot["head"]);
                    let rules = ignore::Rules {
                        files: serde_json::from_value(
                            payload["sourceIgnore"]["gitignores"].clone(),
                        )
                        .unwrap(),
                    };
                    let mut matcher = ignore::Matcher::new(&rules).unwrap();
                    let all_rules = ignore::Rules {
                        files: self.snapshot["files"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|f| ignore::is_rule_file(f["path"].as_str().unwrap()))
                            .map(|f| {
                                (
                                    f["path"].as_str().unwrap().to_owned(),
                                    String::from_utf8(
                                        self.files[f["fileId"].as_str().unwrap()].clone(),
                                    )
                                    .unwrap(),
                                )
                            })
                            .collect(),
                    };
                    let mut cloud_rules = all_rules.clone().normalized().unwrap();
                    for path in payload["rulePaths"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        if let Some(value) = all_rules.files.get(path) {
                            cloud_rules.files.insert(path.into(), value.clone());
                        }
                    }
                    if payload["metadataOnly"] == true {
                        return Ok(HttpResponse { status: 200, body: serde_json::to_vec(&json!({"head":snapshot["head"],"scopeVersion":1,"gitignores":cloud_rules.files,"paths":snapshot["files"].as_array().unwrap().iter().map(|f|f["path"].clone()).collect::<Vec<_>>()})).unwrap() });
                    }
                    snapshot["files"].as_array_mut().unwrap().retain(|f| {
                        cloud_rules.files.contains_key(f["path"].as_str().unwrap())
                            || !matcher
                                .excludes(f["path"].as_str().unwrap(), false)
                                .unwrap()
                    });
                    snapshot["scopeVersion"] = json!(1);
                }
                snapshot
            }
            _ => {
                if self.fail_once.swap(false, Ordering::SeqCst) {
                    return Ok(HttpResponse {
                        status: 503,
                        body: vec![],
                    });
                }
                let id = path
                    .strip_prefix("/games/game_native/files/")
                    .unwrap()
                    .split('?')
                    .next()
                    .unwrap();
                let offset: usize = path.split("offset=").nth(1).unwrap().parse().unwrap();
                let file = &self.files[id];
                let mut bytes = file[offset..(offset + 4 * 1024 * 1024).min(file.len())].to_vec();
                if self.corrupt && !bytes.is_empty() {
                    bytes[0] ^= 1;
                }
                return Ok(HttpResponse {
                    status: 200,
                    body: bytes,
                });
            }
        };
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&value).unwrap(),
        })
    }
}
fn fixture(
    root: &Path,
    source: &[(&str, &[u8])],
    fail_once: bool,
    corrupt: bool,
) -> (Router, Arc<Cloud>) {
    let mut files = BTreeMap::new();
    let manifest: Vec<Value> = source.iter().enumerate().map(|(i, (path, bytes))| {
        let id = format!("file_{i}"); files.insert(id.clone(), bytes.to_vec());
        json!({"path":path,"size":bytes.len(),"sha256":project::digest(bytes),"fileId":id,"mode":"100644"})
    }).collect();
    let cloud = Arc::new(Cloud {
        snapshot: json!({"head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","files":manifest}),
        files,
        calls: Mutex::new(vec![]),
        fail_once: AtomicBool::new(fail_once),
        corrupt,
        supports_ignore: AtomicBool::new(false),
        pause_detail: AtomicBool::new(false),
        pause_file: AtomicBool::new(false),
        file_started: tokio::sync::Notify::new(),
        file_release: tokio::sync::Notify::new(),
        detail_started: tokio::sync::Notify::new(),
        detail_release: tokio::sync::Notify::new(),
        assistance: AtomicBool::new(false),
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
    router.set_enabled(true);
    router
        .put_secret(SERVER, "token", Some("test-device-token".into()))
        .unwrap();
    (router, cloud)
}
async fn finished(router: &Router, root: &Path) -> State {
    let dir = router.dir(root, SERVER);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while router.active(&dir) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    load(&dir.join("state.json")).unwrap()
}
fn params() -> Value {
    json!({"action":"download","project":"downloaded","gameId":"game_native","server":SERVER,"accountId":"owner"})
}

#[tokio::test]
async fn download_progress_is_pollable_between_chunks_and_verified_files() {
    let temp = tempfile::tempdir().unwrap();
    let data = vec![7; 8 * 1024 * 1024];
    let (router, cloud) = fixture(
        temp.path(),
        &[("large.bin", &data), ("empty.txt", b"")],
        false,
        false,
    );
    cloud.pause_file.store(true, Ordering::SeqCst);
    router
        .start_download(temp.path(), SERVER, &params(), router.generation())
        .await
        .unwrap();
    let root = temp.path().join("downloaded").canonicalize().unwrap();
    let dir = router.dir(&root, SERVER);
    for (index, received) in [0, 4 * 1024 * 1024, 0, 4 * 1024 * 1024]
        .into_iter()
        .enumerate()
    {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            cloud.file_started.notified(),
        )
        .await
        .unwrap();
        // Read the persisted state, exactly as a poll or a reopened panel does.
        let state = router.state(&root, &dir, SERVER).unwrap();
        let progress = state.download_progress.unwrap();
        assert_eq!(state.phase, "downloading");
        assert_eq!(progress.total_files, 2);
        assert_eq!(progress.total_bytes, data.len() as u64);
        assert_eq!(progress.completed_bytes, received);
        assert_eq!(progress.completed_files, 0);
        assert!(state.download_updated_at.is_some());
        assert!(state.local_sync_result.is_none());
        if index == 1 {
            let state = router.cancel_sync_task(&root, &dir, SERVER).await.unwrap();
            assert_eq!(state.phase, "cancelled");
            assert_eq!(
                state.download_progress.as_ref().unwrap().completed_bytes,
                received
            );
            cloud.pause_file.store(true, Ordering::SeqCst);
            router
                .spawn_workflow(root.clone(), dir.clone(), state, true, router.generation())
                .unwrap();
            continue;
        }
        cloud.pause_file.store(received == 0, Ordering::SeqCst);
        cloud.file_release.notify_one();
    }
    let state = finished(&router, &root).await;
    assert_eq!(state.phase, "ready", "{:?}", state.error);
    let progress = state.download_progress.unwrap();
    assert_eq!(progress.completed_files, 2);
    assert_eq!(progress.completed_bytes, data.len() as u64);
    assert_eq!(std::fs::read(root.join("large.bin")).unwrap(), data);
    assert_eq!(state.local_sync_result.unwrap().changes.added.len(), 2);
}

#[tokio::test]
async fn corrupt_download_does_not_count_a_verified_file_or_complete() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _) = fixture(temp.path(), &[("index.html", b"cloud")], false, true);
    router
        .start_download(temp.path(), SERVER, &params(), router.generation())
        .await
        .unwrap();
    let root = temp.path().join("downloaded").canonicalize().unwrap();
    let state = finished(&router, &root).await;
    assert_eq!(state.phase, "interrupted");
    assert_eq!(state.download_progress.unwrap().completed_files, 0);
    assert!(state.local_sync_result.is_none());
    assert!(!root.join("index.html").exists());
}

#[tokio::test]
async fn assistance_upload_builds_local_edits_and_keeps_a_matching_completion_base() {
    for has_config in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (sync, cloud) = fixture(
            temp.path(),
            &[
                ("index.html", b"old cloud game"),
                ("removed.js", b"cloud only"),
            ],
            false,
            false,
        );
        cloud.assistance.store(true, Ordering::SeqCst);
        let router = sync.help_router();
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("index.html"), b"local mint game").unwrap();
        std::fs::write(root.join("added.js"), b"local addition").unwrap();
        if has_config {
            std::fs::write(
                root.join(project::CONFIG),
                b"{\"kind\":\"static\",\"outputDir\":\"missing\"}\n",
            )
            .unwrap();
        }
        let mut state = State::new(&root, SERVER.into());
        state.action = "upload".into();
        state.operation = Some("aa".into());
        state.ignore_supported = true;
        state.binding = Some(json!({"gameId":"game_native","helpRequestId":"help_1"}));
        state.head = cloud.snapshot["head"].as_str().map(str::to_owned);
        state.build = project::Build {
            kind: "static".into(),
            output_dir: if has_config { "." } else { "missing" }.into(),
        };
        state.source_paths.insert("removed.js".into());
        let dir = router.dir(&root, SERVER);
        // Stop at a deliberately missing Web output. This exercises the real
        // bound upload preparation without capturing or publishing a fixture.
        let error = router
            .workflow(&root, &dir, &mut state, false)
            .await
            .unwrap_err();
        assert_eq!(error.code, "PLAYABLE_MISSING");
        assert!(error.message.contains("取消本轮并重新上传"));
        assert_eq!(
            state.build.output_dir, "missing",
            "local config is authoritative"
        );
        let op = operation_dir(&dir, &state).unwrap();
        let rules = ignore::Rules::read_for(&root, &state.build, &state.source_paths).unwrap();
        let scan = |path: &Path| {
            project::scan_scoped(path, &state.build, false, &state.source_paths, &rules).unwrap()
        };
        let expected = scan(&root);
        assert_eq!(
            scan(&op.join("merged")),
            expected,
            "upload must use the local tree, including additions and deletions"
        );
        assert_eq!(
            scan(&op.join("build-work")),
            expected,
            "build must use the same source without inventing or rewriting config"
        );
        state.server_job = Some("import_1".into());
        workflow::writeback_upload(&root, &dir, &op, &mut state, "new-head").unwrap();
        assert!(!state.source_paths.contains("removed.js"));
        assert_eq!(state.cloud_head, state.head);
        let base = dir.join(state.base_snapshot.as_ref().unwrap());
        assert_eq!(
            project::scan_scoped(&base, &state.build, false, &state.source_paths, &rules).unwrap(),
            expected
        );
        std::fs::write(root.join("added.js"), b"not delivered yet").unwrap();
        assert_ne!(
            project::scan_scoped(&root, &state.build, false, &state.source_paths, &rules).unwrap(),
            expected,
            "edits after the snapshot must still block completion"
        );
    }
}

#[tokio::test]
async fn assistance_upload_rejects_stale_heads_and_invalid_config_before_building() {
    for issue in ["stale", "json", "path"] {
        let bad_config = issue != "stale";
        let temp = tempfile::tempdir().unwrap();
        let (sync, cloud) = fixture(
            temp.path(),
            &[("index.html", b"new cloud edit")],
            false,
            false,
        );
        cloud.assistance.store(true, Ordering::SeqCst);
        let router = sync.help_router();
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("index.html"), b"local edit").unwrap();
        if bad_config {
            std::fs::write(
                root.join(project::CONFIG),
                if issue == "json" {
                    &b"not json"[..]
                } else {
                    &b"{\"kind\":\"static\",\"outputDir\":\"../escape\"}"[..]
                },
            )
            .unwrap();
        }
        let mut state = State::new(&root, SERVER.into());
        state.action = "upload".into();
        state.operation = Some("aa".into());
        state.ignore_supported = true;
        state.binding = Some(json!({"gameId":"game_native","helpRequestId":"help_1"}));
        state.head = Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into());
        let dir = router.dir(&root, SERVER);
        let error = router
            .workflow(&root, &dir, &mut state, false)
            .await
            .unwrap_err();
        assert_eq!(
            error.code,
            if bad_config {
                "BUILD_CONFIG"
            } else {
                "SOURCE_CHANGED"
            }
        );
        assert!(!operation_dir(&dir, &state)
            .unwrap()
            .join("build-work")
            .exists());
        assert_eq!(
            std::fs::read(root.join("index.html")).unwrap(),
            b"local edit"
        );
        if bad_config {
            assert!(cloud.calls.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn assistance_upload_rejects_confirmed_rules_that_are_not_saved_locally() {
    let temp = tempfile::tempdir().unwrap();
    let (sync, cloud) = fixture(
        temp.path(),
        &[("index.html", b"cloud"), (".gitignore", b"*.tmp\n")],
        false,
        false,
    );
    cloud.assistance.store(true, Ordering::SeqCst);
    let router = sync.help_router();
    let root = temp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("index.html"), b"local edit").unwrap();
    let mut state = State::new(&root, SERVER.into());
    state.action = "upload".into();
    state.operation = Some("aa".into());
    state.ignore_supported = true;
    state.binding = Some(json!({"gameId":"game_native","helpRequestId":"help_1"}));
    state.head = cloud.snapshot["head"].as_str().map(str::to_owned);
    let dir = router.dir(&root, SERVER);
    router
        .workflow(&root, &dir, &mut state, false)
        .await
        .unwrap();
    assert_eq!(state.phase, "scope");
    let revision = state.scope.as_ref().unwrap().revision.clone();
    router
        .confirm_scope(&root, &dir, &mut state, &json!({"revision": revision}))
        .await
        .unwrap();
    let error = router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap_err();
    assert_eq!(error.code, "IGNORE_CHANGED");
    std::fs::write(
        root.join(project::CONFIG),
        b"{\"kind\":\"static\",\"outputDir\":\"missing\"}",
    )
    .unwrap();
    let error = router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap_err();
    assert_eq!(
        error.code, "BUILD_CONFIG",
        "config edits during scope review require a new review"
    );
    assert!(!root.join(".gitignore").exists());
    assert!(!operation_dir(&dir, &state)
        .unwrap()
        .join("build-work")
        .exists());
}

#[tokio::test]
async fn assistance_upload_accepts_inactive_pinned_local_rules() {
    let temp = tempfile::tempdir().unwrap();
    let (sync, cloud) = fixture(
        temp.path(),
        &[("index.html", b"cloud"), (".gitignore", b"ignored/\n")],
        false,
        false,
    );
    cloud.assistance.store(true, Ordering::SeqCst);
    let router = sync.help_router();
    let root = temp.path().join("project");
    std::fs::create_dir_all(root.join("ignored")).unwrap();
    std::fs::write(root.join("index.html"), b"local edit").unwrap();
    std::fs::write(root.join(".gitignore"), b"ignored/\n").unwrap();
    std::fs::write(root.join("ignored/.gitignore"), b"*.tmp\n").unwrap();
    let mut state = State::new(&root, SERVER.into());
    state.action = "upload".into();
    state.operation = Some("aa".into());
    state.ignore_supported = true;
    state.binding = Some(json!({"gameId":"game_native","helpRequestId":"help_1"}));
    state.head = cloud.snapshot["head"].as_str().map(str::to_owned);
    state.build = project::Build {
        kind: "static".into(),
        output_dir: "missing".into(),
    };
    let dir = router.dir(&root, SERVER);
    std::fs::create_dir_all(dir.join("base")).unwrap();
    std::fs::write(dir.join("base/.gitignore"), b"ignored/\n").unwrap();
    assert!(router.prepare_scope(&root, &dir, &mut state).await.unwrap());
    state
        .scope
        .as_mut()
        .unwrap()
        .local
        .files
        .insert("ignored/.gitignore".into(), "*.tmp\n".into());
    let error = router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap_err();
    assert_eq!(
        error.code, "PLAYABLE_MISSING",
        "inactive pinned rules must not block the upload"
    );
    assert_eq!(
        std::fs::read(root.join("ignored/.gitignore")).unwrap(),
        b"*.tmp\n"
    );
}

#[tokio::test]
async fn ignored_download_retries_with_fixed_rules_and_never_requests_recordings() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(
        temp.path(),
        &[
            ("index.html", b"cloud"),
            (ignore::FILE, b"artifacts/\n"),
            ("artifacts/big.webm", b"never download"),
        ],
        true,
        false,
    );
    cloud.supports_ignore.store(true, Ordering::SeqCst);
    router
        .start_download(temp.path(), SERVER, &params(), router.generation())
        .await
        .unwrap();
    let root = temp.path().join("downloaded").canonicalize().unwrap();
    let dir = router.dir(&root, SERVER);
    let mut state = finished(&router, &root).await;
    assert_eq!(state.phase, "interrupted", "{:?}", state.error);
    let revision = state.scope.as_ref().unwrap().revision.clone();
    std::fs::create_dir_all(root.join("artifacts")).unwrap();
    std::fs::write(root.join("artifacts/local.mp4"), b"new local recording").unwrap();
    // Serialized state is what a restarted daemon receives.
    state = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    assert_eq!(state.scope.as_ref().unwrap().revision, revision);
    let result = state.local_sync_result.as_ref().unwrap();
    assert_eq!(result.action, "download");
    assert_eq!(Some(&result.operation_id), state.operation.as_ref());
    assert_eq!(result.path, root);
    assert_eq!(result.changes.added, [".gitignore", "index.html"]);
    assert!(result.changes.modified.is_empty());
    assert!(result.changes.deleted.is_empty());
    assert_eq!(
        std::fs::read(root.join(ignore::FILE)).unwrap(),
        b"artifacts/\n"
    );
    assert_eq!(
        std::fs::read(root.join("artifacts/local.mp4")).unwrap(),
        b"new local recording"
    );
    assert!(!root.join("artifacts/big.webm").exists());
    assert!(!cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|url| url.contains("/files/file_2")));
    assert_eq!(
        cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|url| url.contains("metadataOnly"))
            .count(),
        1
    );
    assert_eq!(
        project::scan(&root, &state.build, false, &state.source_paths)
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "Gear Zero Sync is macOS-only; its Unix semantics fail on Windows, see #783"
)]
async fn interrupted_pull_publishes_original_changes_only_after_recovery_and_retry() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(
        temp.path(),
        &[
            (".gitignore", b"*.tmp\n"),
            ("index.html", b"cloud"),
            ("blocked", b"new"),
        ],
        false,
        false,
    );
    cloud.supports_ignore.store(true, Ordering::SeqCst);
    let root = temp.path().join("user");
    std::fs::create_dir_all(root.join("blocked")).unwrap();
    for (path, bytes) in [
        (".gitignore", &b"*.tmp\n"[..]),
        ("index.html", b"local"),
        ("old.txt", b"delete"),
        ("blocked/keep.tmp", b"protected"),
    ] {
        std::fs::write(root.join(path), bytes).unwrap();
    }
    let dir = router.dir(&root, SERVER);
    std::fs::create_dir_all(dir.join("base")).unwrap();
    std::fs::write(dir.join("base/.gitignore"), b"*.tmp\n").unwrap();
    let mut state = State::new(&root, SERVER.into());
    state.head = Some("old-head".into());
    state.action = "pull".into();
    state.binding = Some(json!({"gameId":"game_native"}));
    state.operation = Some("aabbcc".into());
    state.ignore_supported = true;
    router
        .spawn_workflow(root.clone(), dir.clone(), state, false, router.generation())
        .unwrap();
    let state = finished(&router, &root).await;
    assert_eq!(state.phase, "interrupted", "{:?}", state.error);
    assert!(state.error.is_some());
    assert!(state.local_sync_result.is_none());
    let op = operation_dir(&dir, &state).unwrap();
    assert!(op.join("apply.json").exists());
    assert!(!root.join("old.txt").exists());
    std::fs::rename(root.join("blocked"), root.join("saved.tmp")).unwrap();
    project::recover(&root, &op.join("local"), &op).unwrap();
    assert_eq!(std::fs::read(root.join("old.txt")).unwrap(), b"delete");
    // Resume using the persisted interrupted state, including its old error.
    router
        .spawn_workflow(root.clone(), dir.clone(), state, true, router.generation())
        .unwrap();
    let state = finished(&router, &root).await;
    assert_eq!(state.phase, "ready", "{:?}", state.error);
    assert!(state.error.is_none());
    assert!(!state.recovery_required);
    assert!(state.local_apply_status.is_none());
    let result = state.local_sync_result.unwrap();
    assert_eq!(result.operation_id, "aabbcc");
    assert_eq!(result.changes.added, ["blocked"]);
    assert_eq!(result.changes.modified, ["index.html"]);
    assert_eq!(result.changes.deleted, ["old.txt"]);
    assert_eq!(
        std::fs::read(root.join("saved.tmp/keep.tmp")).unwrap(),
        b"protected"
    );
    assert_eq!(
        std::fs::read(dir.join(state.base_snapshot.unwrap()).join("index.html")).unwrap(),
        b"cloud"
    );
}

#[tokio::test]
async fn rule_migration_pauses_for_review_and_preserves_local_history_on_pull() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(
        temp.path(),
        &[
            ("index.html", b"cloud edit"),
            ("artifacts/history.mp4", b"old cloud recording"),
        ],
        false,
        false,
    );
    cloud.supports_ignore.store(true, Ordering::SeqCst);
    let root = temp.path().join("user");
    std::fs::create_dir_all(root.join("artifacts")).unwrap();
    std::fs::write(root.join("index.html"), b"base").unwrap();
    std::fs::write(root.join(ignore::FILE), b"artifacts/\n").unwrap();
    std::fs::write(root.join("artifacts/history.mp4"), b"local recording").unwrap();
    let dir = router.dir(&root, SERVER);
    std::fs::create_dir_all(dir.join("base")).unwrap();
    std::fs::write(dir.join("base/index.html"), b"base").unwrap();
    let mut state = State::new(&root, SERVER.into());
    state.head = Some("old-head".into());
    state.action = "pull".into();
    state.binding = Some(json!({"gameId":"game_native"}));
    state.operation = Some("aabb".into());
    state.ignore_supported = true;
    router
        .workflow(&root, &dir, &mut state, false)
        .await
        .unwrap();
    assert_eq!(state.phase, "scope");
    let scope = state.scope.as_ref().unwrap();
    assert_eq!(scope.excluded_paths, ["artifacts/history.mp4"]);
    let revision = scope.revision.clone();
    assert!(!cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|url| url.contains("/files/")));
    assert!(router
        .confirm_scope(&root, &dir, &mut state, &json!({"revision":"stale"}))
        .await
        .is_err());
    router
        .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
        .await
        .unwrap();
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    assert_eq!(
        std::fs::read(root.join("index.html")).unwrap(),
        b"cloud edit"
    );
    assert_eq!(
        std::fs::read(root.join("artifacts/history.mp4")).unwrap(),
        b"local recording"
    );
    assert_eq!(state.head, state.cloud_head);
    let restored: State = load(&dir.join("state.json")).unwrap();
    let result = restored.local_sync_result.unwrap();
    assert_eq!(result.operation_id, "aabb");
    assert_eq!(result.action, "pull");
    assert_eq!(result.path, root);
    assert_eq!(result.head, state.head);
    assert!(result.completed_at > 0);
    assert_eq!(result.changes.modified, ["index.html"]);
    assert!(!result
        .changes
        .deleted
        .iter()
        .any(|p| p.starts_with("artifacts/")));
}

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn nested_rule_conflict_is_resolved_before_source_conflicts_and_requires_review() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(
        temp.path(),
        &[
            ("index.html", b"cloud\n"),
            ("assets/.gitignore", b"cloud.tmp\n"),
        ],
        false,
        false,
    );
    cloud.supports_ignore.store(true, Ordering::SeqCst);
    let root = temp.path().join("user");
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(root.join("index.html"), b"local\n").unwrap();
    std::fs::write(root.join("assets/.gitignore"), b"local.tmp\n").unwrap();
    let dir = router.dir(&root, SERVER);
    std::fs::create_dir_all(dir.join("base/assets")).unwrap();
    std::fs::write(dir.join("base/index.html"), b"base\n").unwrap();
    std::fs::write(dir.join("base/assets/.gitignore"), b"base.tmp\n").unwrap();
    let mut state = State::new(&root, SERVER.into());
    state.head = Some("old-head".into());
    state.action = "pull".into();
    state.binding = Some(json!({"gameId":"game_native"}));
    state.operation = Some("aabbcc".into());
    state.ignore_supported = true;
    router
        .workflow(&root, &dir, &mut state, false)
        .await
        .unwrap();
    assert_eq!(state.phase, "scope");
    assert!(state.conflicts.is_empty());
    assert_eq!(
        state.scope.as_ref().unwrap().rule_conflicts,
        ["assets/.gitignore"]
    );
    assert!(!cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|url| url.contains("/files/")));
    let revision = state.scope.as_ref().unwrap().revision.clone();
    router
        .confirm_scope(
            &root,
            &dir,
            &mut state,
            &json!({"revision":revision,"path":"assets/.gitignore","choice":"cloud"}),
        )
        .await
        .unwrap();
    assert!(!state.scope.as_ref().unwrap().confirmed);
    assert!(!state.scope.as_ref().unwrap().conflict);
    assert_ne!(state.scope.as_ref().unwrap().revision, revision);
    assert!(router
        .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
        .await
        .is_err());
    let revision = state.scope.as_ref().unwrap().revision.clone();
    router
        .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
        .await
        .unwrap();
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "conflicts");
    assert_eq!(state.conflicts, ["index.html"]);
    assert_eq!(
        std::fs::read(root.join("assets/.gitignore")).unwrap(),
        b"local.tmp\n"
    );
}

#[tokio::test]
async fn legacy_download_resumes_after_server_upgrade_without_changing_wire_protocol() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(temp.path(), &[("index.html", b"cloud")], true, false);
    router
        .start_download(temp.path(), SERVER, &params(), router.generation())
        .await
        .unwrap();
    let root = temp.path().join("downloaded").canonicalize().unwrap();
    let mut state = finished(&router, &root).await;
    assert_eq!(state.phase, "interrupted");
    let mut legacy = serde_json::to_value(&state).unwrap();
    legacy.as_object_mut().unwrap().remove("ignoreSupported");
    legacy.as_object_mut().unwrap().remove("scope");
    state = serde_json::from_value(legacy).unwrap();
    cloud.supports_ignore.store(true, Ordering::SeqCst);
    router
        .workflow(&root, &router.dir(&root, SERVER), &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    assert!(state.scope.is_none());
    assert!(!cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|url| url.contains("scopeVersion")));
}

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn reentering_local_rule_file_conflicts_before_writeback_and_can_be_reedited() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(
        temp.path(),
        &[
            ("index.html", b"cloud"),
            (ignore::FILE, b""),
            ("assets/.gitignore", b"cloud.tmp\n"),
        ],
        false,
        false,
    );
    cloud.supports_ignore.store(true, Ordering::SeqCst);
    let root = temp.path().join("user");
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(root.join("index.html"), b"base").unwrap();
    std::fs::write(root.join(ignore::FILE), b"assets/\n").unwrap();
    std::fs::write(root.join("assets/.gitignore"), b"local.tmp\n").unwrap();
    let dir = router.dir(&root, SERVER);
    std::fs::create_dir_all(dir.join("base")).unwrap();
    std::fs::write(dir.join("base/index.html"), b"base").unwrap();
    std::fs::write(dir.join("base/.gitignore"), b"assets/\n").unwrap();
    let mut state = State::new(&root, SERVER.into());
    state.head = Some("old-head".into());
    state.action = "pull".into();
    state.binding = Some(json!({"gameId":"game_native"}));
    state.operation = Some("112233".into());
    state.ignore_supported = true;
    router
        .workflow(&root, &dir, &mut state, false)
        .await
        .unwrap();
    assert_eq!(state.phase, "scope");
    assert_eq!(
        state.scope.as_ref().unwrap().rule_conflicts,
        ["assets/.gitignore"]
    );
    assert!(!cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|url| url.contains("/files/")));
    for content in ["mistake.tmp\n", "resolved.tmp\n"] {
        let revision = state.scope.as_ref().unwrap().revision.clone();
        router.confirm_scope(&root, &dir, &mut state, &json!({"revision":revision,"path":"assets/.gitignore","choice":"manual","content":content})).await.unwrap();
        assert!(!state.scope.as_ref().unwrap().confirmed);
        assert_eq!(
            state.scope.as_ref().unwrap().rules.files["assets/.gitignore"],
            content
        );
    }
    let revision = state.scope.as_ref().unwrap().revision.clone();
    router
        .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
        .await
        .unwrap();
    let before_apply = state.clone();
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    assert_eq!(
        std::fs::read(root.join("assets/.gitignore")).unwrap(),
        b"resolved.tmp\n"
    );
    // Simulate a crash after all files were written but before state was saved.
    state = load(&dir.join("state.json")).unwrap();
    state.head = before_apply.head;
    state.base_snapshot = before_apply.base_snapshot;
    state.phase = "applying".into();
    save(&dir.join("state.json"), &state).unwrap();
    state = load(&dir.join("state.json")).unwrap();
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    assert_eq!(
        state.head.as_deref(),
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert_eq!(state.head, state.cloud_head);
    assert_eq!(
        std::fs::read(root.join("assets/.gitignore")).unwrap(),
        b"resolved.tmp\n"
    );
    std::fs::write(root.join(ignore::FILE), b"unexpected/\n").unwrap();
    assert_eq!(
        router
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap_err()
            .code,
        "IGNORE_CHANGED"
    );
}

#[tokio::test]
async fn reentering_cloud_rules_are_reviewed_before_blobs_and_remain_pinned_after_reedit() {
    for reexclude in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (router, cloud) = fixture(
            temp.path(),
            &[
                ("index.html", b"cloud"),
                (ignore::FILE, b"artifacts/\n"),
                ("artifacts/.gitignore", b"*.tmp\n"),
                ("artifacts/cache.tmp", b"never download"),
            ],
            false,
            false,
        );
        let root = temp.path().join("user");
        std::fs::create_dir_all(root.join("artifacts")).unwrap();
        std::fs::write(root.join("index.html"), b"base").unwrap();
        std::fs::write(root.join(ignore::FILE), b"").unwrap();
        std::fs::write(root.join("artifacts/.gitignore"), b"local.tmp\n").unwrap();
        let dir = router.dir(&root, SERVER);
        std::fs::create_dir_all(dir.join("base")).unwrap();
        std::fs::write(dir.join("base/index.html"), b"base").unwrap();
        std::fs::write(dir.join("base/.gitignore"), b"artifacts/\n").unwrap();
        let mut state = State::new(&root, SERVER.into());
        state.head = Some("old-head".into());
        state.action = "pull".into();
        state.binding = Some(json!({"gameId":"game_native"}));
        state.operation = Some("778899".into());
        state.ignore_supported = true;
        router
            .workflow(&root, &dir, &mut state, false)
            .await
            .unwrap();
        assert_eq!(state.phase, "scope");
        assert_eq!(
            state.scope.as_ref().unwrap().rule_conflicts,
            ["artifacts/.gitignore"]
        );
        assert!(!cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains("/files/")));
        let revision = state.scope.as_ref().unwrap().revision.clone();
        router
            .confirm_scope(
                &root,
                &dir,
                &mut state,
                &json!({"revision":revision,"path":"artifacts/.gitignore","choice":"cloud"}),
            )
            .await
            .unwrap();
        if reexclude {
            let revision = state.scope.as_ref().unwrap().revision.clone();
            router.confirm_scope(&root, &dir, &mut state, &json!({"revision":revision,"path":ignore::FILE,"choice":"manual","content":"artifacts/\n"})).await.unwrap();
        }
        let revision = state.scope.as_ref().unwrap().revision.clone();
        router
            .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
            .await
            .unwrap();
        router
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap();
        assert_eq!(state.phase, "ready");
        assert_eq!(
            std::fs::read(root.join("artifacts/.gitignore")).unwrap(),
            if reexclude {
                b"local.tmp\n".as_slice()
            } else {
                b"*.tmp\n"
            }
        );
        let ignored_id = cloud.snapshot["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == "artifacts/cache.tmp")
            .unwrap()["fileId"]
            .as_str()
            .unwrap();
        assert!(!cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains(&format!("/files/{ignored_id}"))));
    }
}

#[tokio::test]
async fn first_upload_rule_review_can_be_edited_again_before_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(temp.path(), &[("index.html", b"unused")], false, false);
    let root = temp.path().join("unbound");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(ignore::FILE), b"artifacts/\n").unwrap();
    std::fs::write(root.join("index.html"), b"local").unwrap();
    let dir = router.dir(&root, SERVER);
    let mut state = State::new(&root, SERVER.into());
    state.action = "push".into();
    state.operation = Some("445566".into());
    state.ignore_supported = true;
    router
        .workflow(&root, &dir, &mut state, false)
        .await
        .unwrap();
    assert_eq!(state.phase, "scope");
    for content in ["mistake/\n", "artifacts/\n"] {
        let revision = state.scope.as_ref().unwrap().revision.clone();
        router.confirm_scope(&root, &dir, &mut state, &json!({"revision":revision,"path":ignore::FILE,"choice":"manual","content":content})).await.unwrap();
        assert!(!state.scope.as_ref().unwrap().confirmed);
        assert_eq!(
            state.scope.as_ref().unwrap().rules.files[ignore::FILE],
            content
        );
    }
    let revision = state.scope.as_ref().unwrap().revision.clone();
    router
        .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
        .await
        .unwrap();
    assert!(state.scope.as_ref().unwrap().confirmed);
    assert!(cloud.calls.lock().unwrap().is_empty());
    assert_eq!(
        std::fs::read(root.join(ignore::FILE)).unwrap(),
        b"artifacts/\n"
    );
}

#[tokio::test]
async fn scope_can_be_cancelled_without_an_active_worker_or_server_job() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
    let root = temp.path().join("user");
    std::fs::create_dir_all(&root).unwrap();
    let dir = router.dir(&root, SERVER);
    let mut state = State::new(&root, SERVER.into());
    state.phase = "scope".into();
    state.operation = Some("123abc".into());
    save(&dir.join("state.json"), &state).unwrap();
    assert!(!router.active(&dir));
    assert_eq!(
        router
            .cancel_sync_task(&root, &dir, SERVER)
            .await
            .unwrap()
            .phase,
        "cancelled"
    );
}

#[tokio::test]
async fn downloads_native_godot_web_and_imported_recipes_without_building() {
    for (source, kind, output) in [
        (
            vec![("project.godot", b"config_version=5".as_slice())],
            "godot",
            "build",
        ),
        (
            vec![
                (
                    "package.json",
                    b"{\"scripts\":{\"build\":\"must-not-run\"}}".as_slice(),
                ),
                ("pnpm-lock.yaml", b"lockfileVersion: 9.0".as_slice()),
            ],
            "pnpm",
            "dist",
        ),
        (
            vec![
                ("index.html", b"<h1>cloud</h1>".as_slice()),
                ("assets/target/sprite.png", b"sprite".as_slice()),
                ("assets/target.png", b"sibling sprite".as_slice()),
                (".cache/tracked.txt", b"tracked source".as_slice()),
                (".cache.json", b"sibling source".as_slice()),
            ],
            "static",
            ".",
        ),
        (
            vec![
                ("index.html", b"<h1>cloud</h1>".as_slice()),
                (
                    "public-out/tracked.txt",
                    b"tracked output source".as_slice(),
                ),
                (
                    "gear-zero.build.json",
                    b"{\"kind\":\"npm\",\"outputDir\":\"public-out\"}".as_slice(),
                ),
            ],
            "npm",
            "public-out",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (router, _) = fixture(temp.path(), &source, false, false);
        router
            .start_download(temp.path(), SERVER, &params(), router.generation())
            .await
            .unwrap();
        let root = temp.path().join("downloaded").canonicalize().unwrap();
        let state = finished(&router, &root).await;
        assert_eq!(state.phase, "ready", "{:?}", state.error);
        assert_eq!(state.binding.as_ref().unwrap()["gameId"], "game_native");
        assert_eq!(
            state.head.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(state.account_id.as_deref(), Some("owner"));
        assert_eq!(state.build.kind, kind);
        assert_eq!(state.build.output_dir, output);
        assert!(!state.configured);
        let source_files = project::scan(&root, &state.build, false, &state.source_paths).unwrap();
        for (path, bytes) in source {
            assert!(
                source_files.iter().any(|file| file.path == path),
                "next upload must keep {path}"
            );
            assert_eq!(std::fs::read(root.join(path)).unwrap(), bytes);
            assert_eq!(
                std::fs::read(
                    router
                        .dir(&root, SERVER)
                        .join(state.base_snapshot.as_ref().unwrap())
                        .join(path)
                )
                .unwrap(),
                bytes
            );
        }
        std::fs::create_dir_all(root.join(".cache")).unwrap();
        std::fs::write(root.join(".cache/generated.txt"), b"untracked cache").unwrap();
        assert!(
            !project::scan(&root, &state.build, false, &state.source_paths)
                .unwrap()
                .iter()
                .any(|file| file.path == ".cache/generated.txt")
        );
    }
}

#[tokio::test]
async fn account_changes_cannot_cross_download_startup() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
    cloud.pause_detail.store(true, Ordering::SeqCst);
    let task_router = router.clone();
    let workspace = temp.path().to_owned();
    let start = tokio::spawn(async move {
        task_router
            .start_download(&workspace, SERVER, &params(), task_router.generation())
            .await
    });
    cloud.detail_started.notified().await;
    assert!(
        router.changing_account(SERVER).is_err(),
        "logout and approval must refuse during authorization"
    );
    cloud.detail_release.notify_one();
    start.await.unwrap().unwrap();
    let root = temp.path().join("downloaded").canonicalize().unwrap();
    assert_eq!(finished(&router, &root).await.phase, "ready");
    assert!(router.changing_account(SERVER).is_ok());
}

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn retry_keeps_original_cloud_snapshot_and_concurrent_local_edits() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(temp.path(), &[("index.html", b"cloud")], true, false);
    router
        .start_download(temp.path(), SERVER, &params(), router.generation())
        .await
        .unwrap();
    let root = temp.path().join("downloaded").canonicalize().unwrap();
    let mut state = finished(&router, &root).await;
    assert_eq!(state.phase, "interrupted");
    assert!(state.head.is_none());
    std::fs::write(root.join("local.txt"), "keep me").unwrap();
    router
        .workflow(&root, &router.dir(&root, SERVER), &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    assert_eq!(std::fs::read(root.join("local.txt")).unwrap(), b"keep me");
    assert_eq!(std::fs::read(root.join("index.html")).unwrap(), b"cloud");
    assert_eq!(
        cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|url| url.ends_with("/source"))
            .count(),
        1
    );
}

#[tokio::test]
async fn failed_digest_never_writes_cloud_files_or_marks_completion() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _) = fixture(temp.path(), &[("index.html", b"cloud")], false, true);
    router
        .start_download(temp.path(), SERVER, &params(), router.generation())
        .await
        .unwrap();
    let root = temp.path().join("downloaded").canonicalize().unwrap();
    let state = finished(&router, &root).await;
    assert_eq!(state.phase, "interrupted");
    assert!(state.local_sync_result.is_none());
    assert!(state.head.is_none());
    assert!(!root.join("index.html").exists());
    assert!(state.error.unwrap().contains("摘要"));
}

#[tokio::test]
async fn stale_account_and_environment_do_not_create_a_directory() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
    for (key, value) in [
        ("server", "https://zero.alayalab.ai"),
        ("accountId", "other"),
    ] {
        let mut input = params();
        input[key] = json!(value);
        assert!(router
            .start_download(temp.path(), SERVER, &input, router.generation())
            .await
            .is_err());
        assert!(!temp.path().join("downloaded").exists());
    }
}

#[test]
fn only_new_contained_directories_are_accepted() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("games")).unwrap();
    assert!(download::new_target(temp.path(), "games/new").is_ok());
    for path in [
        "games",
        ".",
        "../new",
        "games/../new",
        "/tmp/new",
        ".git/new",
        "missing/new",
    ] {
        assert!(download::new_target(temp.path(), path).is_err(), "{path}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(temp.path().join("games"), temp.path().join("link")).unwrap();
        assert!(download::new_target(temp.path(), "link/new").is_err());
        assert!(download::new_target(temp.path(), "link").is_err());
    }
}

#[test]
fn validates_entire_manifest_before_fetching_any_file() {
    let file = json!({"path":"index.html","size":0,"sha256":project::digest(b""),"fileId":"file_0","mode":"100644"});
    for (key, value) in [
        ("path", json!("../private")),
        ("size", json!(project::MAX_FILE + 1)),
        ("mode", json!("120000")),
        ("fileId", json!("../file")),
        ("sha256", json!("bad")),
    ] {
        let mut invalid = file.clone();
        invalid[key] = value;
        assert!(
            download::validate_snapshot(&json!({"files":[invalid]})).is_err(),
            "{key}"
        );
    }
    for path in ["INDEX.HTML", "index.html/child"] {
        let mut other = file.clone();
        other["path"] = json!(path);
        assert!(download::validate_snapshot(&json!({"files":[file,other]})).is_err());
    }
}

#[tokio::test]
async fn helper_download_scopes_every_request_and_keeps_grant_in_restart_state() {
    for scoped in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (router, cloud) = fixture(
            temp.path(),
            if scoped {
                &[
                    ("index.html", b"cloud source"),
                    (".gitignore", b"artifacts/\n"),
                    ("artifacts/big.webm", b"recording"),
                ]
            } else {
                &[("index.html", b"cloud source")]
            },
            false,
            false,
        );
        cloud.assistance.store(true, Ordering::SeqCst);
        cloud.supports_ignore.store(scoped, Ordering::SeqCst);
        let mut input = params();
        input["helpRequestId"] = json!("help_1");
        router
            .start_download(temp.path(), SERVER, &input, router.generation())
            .await
            .unwrap();
        let root = temp.path().join("downloaded").canonicalize().unwrap();
        let state = finished(&router, &root).await;
        assert_eq!(state.phase, "ready", "{:?}", state.error);
        assert_eq!(state.binding.as_ref().unwrap()["helpRequestId"], "help_1");
        assert!(
            state.help_import_id.is_none(),
            "a download is not a delivered version"
        );
        assert_eq!(
            std::fs::read(root.join("index.html")).unwrap(),
            b"cloud source"
        );
        assert!(
            root.join(".git").is_dir(),
            "isolate a project downloaded below an existing Git repository"
        );
        assert!(!root.join("artifacts/big.webm").exists());
        if scoped {
            assert!(cloud
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|url| url.contains("scopeVersion=1&metadataOnly=true&helpRequestId=help_1")));
        }
        assert!(cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|url| url.ends_with("/source?helpRequestId=help_1")));
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn helper_download_under_a_linked_workspace_can_poll_before_project_registration() {
    struct Local;
    impl ReplyContext for Local {
        fn connection_id(&self) -> &str {
            "fixture-local"
        }
        fn reply(&self, _: cadre_protocol::generated::DaemonEvent) {}
    }
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    let alias = temp.path().join("alias");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let (mut router, cloud) = fixture(
        temp.path(),
        &[("index.html", b"cloud source")],
        false,
        false,
    );
    cloud.assistance.store(true, Ordering::SeqCst);
    crate::paths::write_plugin_config(
        &router.0.state_dir,
        PLUGIN_ID,
        &BTreeMap::from([("server".into(), SERVER.into())]),
    )
    .unwrap();
    let granted = alias.to_string_lossy().into_owned();
    let allowed = Arc::new(AtomicBool::new(true));
    let grant_enabled = allowed.clone();
    Arc::get_mut(&mut router.0).unwrap().authorizer = Arc::new(StudioAuthorizer::new(
        Arc::new(NoSessions),
        Arc::new(cadre_fs::FsAuthorizer::new(
            cadre_fs::FsRootSources::new()
                .projects(move || {
                    if grant_enabled.load(Ordering::SeqCst) {
                        vec![cadre_fs::RootSource::new("parent", granted.clone())]
                    } else {
                        vec![]
                    }
                })
                .build(),
            Arc::new(|_| Some(Role::Owner)),
        )),
    ));
    let router = router.help_router();
    router.set_enabled(true);
    crate::paths::write_plugin_config(
        &router.0.state_dir,
        HELP_PLUGIN_ID,
        &BTreeMap::from([("server".into(), SERVER.into())]),
    )
    .unwrap();
    let mut call = PluginCall {
        r#type: PluginCall::TYPE.into(),
        plugin_id: HELP_PLUGIN_ID.into(),
        contribution_id: "cadre.gear-zero-help.editor".into(),
        instance_id: None,
        request_id: None,
        method: "help.download".into(),
        context: cadre_protocol::generated::PluginContextRef {
            machine_id: "local".into(),
            session_id: None,
            workspace_path: None,
        },
        params: Some(
            json!({"server":SERVER,"accountId":"owner","requestId":"help_1","parent":alias,"name":"downloaded"}),
        ),
    };
    let mut attachment_call = call.clone();
    attachment_call.method = "help.attachment".into();
    attachment_call.params.as_mut().unwrap()["attachmentId"] = json!("file_end");
    attachment_call.params.as_mut().unwrap()["offset"] = json!(128 * 1024 * 1024);
    assert_eq!(
        router
            .answer(&attachment_call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "ATTACHMENT_TOO_LARGE"
    );
    attachment_call.params.as_mut().unwrap()["attachmentId"] = json!("file_empty");
    assert_eq!(
        router
            .answer(&attachment_call, &Local, router.generation())
            .await
            .unwrap()["base64"],
        ""
    );
    let started = router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    let root = real.join("downloaded").canonicalize().unwrap();
    assert_eq!(finished(&router, &root).await.phase, "ready");
    call.method = "help.project".into();
    let polled = router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    assert_eq!(polled["state"]["phase"], "ready");
    assert_eq!(polled["path"], started["path"]);
    assert_eq!(polled["path"], root.to_string_lossy().as_ref());
    // The machine lobby resumes through task.start on the helper delivery contribution.
    let dir = router.dir(&root, SERVER);
    let mut interrupted = router.state(&root, &dir, SERVER).unwrap();
    interrupted.phase = "interrupted".into();
    save(&dir.join("state.json"), &interrupted).unwrap();
    call.method = "help.resume".into();
    let resumed = router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    assert_eq!(resumed["active"], true);
    assert_eq!(finished(&router, &root).await.phase, "ready");

    let original = router.state(&root, &dir, SERVER).unwrap();
    for wrong_account in [false, true] {
        let mut remapped = original.clone();
        if wrong_account {
            remapped.account_id = Some("different-helper".into());
        } else {
            remapped.binding.as_mut().unwrap()["helpRequestId"] = json!("help_other");
        }
        save(&dir.join("state.json"), &remapped).unwrap();
        for method in ["help.resume", "help.recover"] {
            call.method = method.into();
            let error = router
                .answer(&call, &Local, router.generation())
                .await
                .unwrap_err();
            assert_eq!(error.code, "HELP_LOCAL_UNAVAILABLE");
            assert_eq!(
                error.message,
                "本地项目已关联到其他任务或账号，请重新打开当前任务。"
            );
        }
    }
    save(&dir.join("state.json"), &original).unwrap();
    let saved: String = load(&router.help_path(SERVER, "owner", "help_1")).unwrap();
    assert_eq!(saved, alias.join("downloaded").to_string_lossy().as_ref());
    call.method = "help.complete".into();
    let refused = router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap_err();
    assert_eq!(
        refused.code, "HELP_DELIVERY_REQUIRED",
        "completion must read the same canonical sync state"
    );
    // The saved path remains subject to current filesystem grants.
    allowed.store(false, Ordering::SeqCst);
    call.method = "help.project".into();
    let refused = router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap_err();
    assert_eq!(refused.code, "HELP_LOCAL_UNAVAILABLE");
    let mapping = router.help_path(SERVER, "owner", "help_1");
    let dir = router.dir(&root, SERVER);
    let mut state = router.state(&root, &dir, SERVER).unwrap();
    state.phase = "interrupted".into();
    state.action = "push".into();
    state.server_job = Some("import_pending".into());
    save(&dir.join("state.json"), &state).unwrap();
    call.method = "help.forget".into();
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "TASK_PENDING"
    );
    assert!(mapping.exists(), "never orphan an unconfirmed upload");
    state.server_job = None;
    state.action = "download".into();
    let journal = operation_dir(&dir, &state).unwrap().join("apply.json");
    std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
    std::fs::write(&journal, b"{}").unwrap();
    save(&dir.join("state.json"), &state).unwrap();
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "TASK_PENDING",
        "actual journal must block even when cached recovery flag is false"
    );
    std::fs::remove_file(journal).unwrap();
    state.phase = "ready".into();
    save(&dir.join("state.json"), &state).unwrap();
    let pending = tokio::spawn(std::future::pending::<()>());
    router.0.tasks.lock().unwrap().insert(
        dir.clone(),
        ("busy".into(), pending.abort_handle(), PLUGIN_ID),
    );
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "TASK_ACTIVE"
    );
    pending.abort();
    let _ = pending.await;
    router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    assert!(!mapping.exists());
    assert_eq!(
        std::fs::read(root.join("index.html")).unwrap(),
        b"cloud source",
        "forget must keep local files"
    );
    assert!(
        dir.join("state.json").exists(),
        "keep recovery and sync history"
    );
    allowed.store(true, Ordering::SeqCst);
    call.method = "help.download".into();
    call.params.as_mut().unwrap()["name"] = json!("retry");
    // A failed start rolls back its reservation and leaves no running worker.
    let retry = real.canonicalize().unwrap().join("retry");
    let retry_state = router.dir(&retry, SERVER).join("state.json");
    save(&retry_state, &state).unwrap();
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "DIRECTORY_EXISTS"
    );
    assert!(!mapping.exists());
    assert!(!retry.exists());
    std::fs::remove_file(&retry_state).unwrap();
    // If the mapping cannot be persisted, don't even start a download.
    let parent = mapping.parent().unwrap();
    std::fs::remove_dir(parent).unwrap();
    std::fs::write(parent, b"write failure fixture").unwrap();
    assert!(router
        .answer(&call, &Local, router.generation())
        .await
        .is_err());
    assert!(!retry.exists());
    std::fs::remove_file(parent).unwrap();
    router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    assert_eq!(finished(&router, &retry).await.phase, "ready");
    call.method = "help.project".into();
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap()["path"],
        retry.to_string_lossy().as_ref()
    );
    // Crash between directory creation and state persistence: expose a reset, not idle/resume.
    std::fs::remove_file(&retry_state).unwrap();
    assert_eq!(
        router
            .answer(&call, &Local, router.generation())
            .await
            .unwrap_err()
            .code,
        "HELP_LOCAL_UNAVAILABLE"
    );
    call.method = "help.forget".into();
    router
        .answer(&call, &Local, router.generation())
        .await
        .unwrap();
    assert!(!mapping.exists());
    assert!(retry.join("index.html").exists());
}

#[test]
fn preview_configuration_accepts_only_our_tagged_https_service() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _) = fixture(
        temp.path(),
        &[("index.html", b"cloud source")],
        false,
        false,
    );
    for (url, allowed) in [
        (
            "https://pv-codex-help-123---gear-zero-frontend-preview-pdmzyriria-an.a.run.app",
            true,
        ),
        (
            "http://pv-help---gear-zero-frontend-preview-pdmzyriria-an.a.run.app",
            false,
        ),
        (
            "https://pv-help---gear-zero-frontend-preview-other-an.a.run.app",
            false,
        ),
        (
            "https://pv-help---gear-zero-frontend-preview-pdmzyriria-an.a.run.app.evil.test",
            false,
        ),
        (
            "https://user:pass@pv-help---gear-zero-frontend-preview-pdmzyriria-an.a.run.app",
            false,
        ),
        (
            "https://pv-help---gear-zero-frontend-preview-pdmzyriria-an.a.run.app/api",
            false,
        ),
        (
            "https://pv-help---gear-zero-frontend-preview-pdmzyriria-an.a.run.app?x=1",
            false,
        ),
        (
            "https://pv----gear-zero-frontend-preview-pdmzyriria-an.a.run.app",
            false,
        ),
    ] {
        crate::paths::write_plugin_config(
            &router.0.state_dir,
            PLUGIN_ID,
            &BTreeMap::from([
                ("server".into(), "preview".into()),
                ("previewUrl".into(), url.into()),
            ]),
        )
        .unwrap();
        assert_eq!(router.server().is_ok(), allowed, "{url}");
    }
}

#[tokio::test]
async fn existing_download_requires_a_truly_empty_directory() {
    for entry in ["index.html", ".hidden", ".git", "empty-child"] {
        let temp = tempfile::tempdir().unwrap();
        let (router, cloud) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
        let root = temp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        if matches!(entry, ".git" | "empty-child") {
            std::fs::create_dir(root.join(entry)).unwrap();
        } else {
            std::fs::write(root.join(entry), b"user file").unwrap();
        }
        let mut input = params();
        input["project"] = json!("project");
        input["existing"] = json!(true);
        let error = router
            .start_download(temp.path(), SERVER, &input, router.generation())
            .await
            .unwrap_err();
        assert_eq!(error.code, "DIRECTORY_NOT_EMPTY", "{entry}");
        assert!(root.join(entry).exists());
        assert!(cloud.calls.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn empty_download_supports_workspace_root_and_selected_directory() {
    for relative in [".", "selected"] {
        let temp = tempfile::tempdir().unwrap();
        let (router, _) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let root = if relative == "." {
            workspace.clone()
        } else {
            let root = workspace.join(relative);
            std::fs::create_dir(&root).unwrap();
            root
        };
        let mut input = params();
        input["project"] = json!(relative);
        input["existing"] = json!(true);
        router
            .start_download(&workspace, SERVER, &input, router.generation())
            .await
            .unwrap();
        let state = finished(&router, &root.canonicalize().unwrap()).await;
        assert_eq!(state.phase, "ready", "{:?}", state.error);
        assert_eq!(
            serde_json::to_value(&state).unwrap()["emptyDirectoryDownload"],
            true
        );
        assert_eq!(std::fs::read(root.join("index.html")).unwrap(), b"cloud");
        assert_eq!(
            state.local_sync_result.unwrap().changes.added,
            ["index.html"]
        );
    }
}

#[tokio::test]
async fn empty_download_rechecks_after_authorization() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    cloud.pause_detail.store(true, Ordering::SeqCst);
    let mut input = params();
    input["project"] = json!("project");
    input["existing"] = json!(true);
    let worker = router.clone();
    let workspace = temp.path().to_owned();
    let task = tokio::spawn(async move {
        worker
            .start_download(&workspace, SERVER, &input, worker.generation())
            .await
    });
    cloud.detail_started.notified().await;
    std::fs::write(root.join("index.html"), b"user during authorization").unwrap();
    cloud.detail_release.notify_one();
    assert_eq!(task.await.unwrap().unwrap_err().code, "DIRECTORY_NOT_EMPTY");
    assert_eq!(
        std::fs::read(root.join("index.html")).unwrap(),
        b"user during authorization"
    );
}

#[tokio::test]
async fn empty_download_does_not_overwrite_files_created_during_transfer_or_cancelled_retry() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    cloud.pause_file.store(true, Ordering::SeqCst);
    let mut input = params();
    input["project"] = json!("project");
    input["existing"] = json!(true);
    router
        .start_download(temp.path(), SERVER, &input, router.generation())
        .await
        .unwrap();
    cloud.file_started.notified().await;
    std::fs::write(root.join("index.html"), b"user during download").unwrap();
    cloud.file_release.notify_one();
    let root = root.canonicalize().unwrap();
    let mut state = finished(&router, &root).await;
    assert_eq!(state.phase, "interrupted");
    assert!(state.error.as_ref().unwrap().contains("下载目录已变化"));
    state.phase = "cancelled".into();
    let dir = router.dir(&root, SERVER);
    save(&dir.join("state.json"), &state).unwrap();
    // A fresh daemon must retain the empty baseline, even after cancellation.
    let (restarted, _) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
    let mut state: State = load(&dir.join("state.json")).unwrap();
    assert!(restarted
        .workflow(&root, &dir, &mut state, true)
        .await
        .is_err());
    assert_eq!(
        std::fs::read(root.join("index.html")).unwrap(),
        b"user during download"
    );
    std::fs::rename(root.join("index.html"), temp.path().join("saved-user.html")).unwrap();
    restarted
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    assert_eq!(std::fs::read(root.join("index.html")).unwrap(), b"cloud");
    assert_eq!(
        std::fs::read(temp.path().join("saved-user.html")).unwrap(),
        b"user during download"
    );
}

#[tokio::test]
async fn existing_download_refuses_bound_and_unfinished_directories_but_accepts_idle_settings() {
    for phase in ["idle", "ready", "interrupted", "cancelled"] {
        let temp = tempfile::tempdir().unwrap();
        let (router, _) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
        let root = temp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let dir = router.dir(&root, SERVER);
        let mut state = State::new(&root, SERVER.into());
        state.phase = phase.into();
        if phase != "idle" {
            state.binding = Some(json!({"gameId":"game_native"}));
            state.operation = Some("aabb".into());
        }
        save(&dir.join("state.json"), &state).unwrap();
        let mut input = params();
        input["project"] = json!("project");
        input["existing"] = json!(true);
        let result = router
            .start_download(temp.path(), SERVER, &input, router.generation())
            .await;
        if phase == "idle" {
            result.unwrap();
            assert_eq!(finished(&router, &root).await.phase, "ready");
        } else {
            assert_eq!(
                result.unwrap_err().code,
                if phase == "ready" {
                    "ALREADY_BOUND"
                } else {
                    "TASK_PENDING"
                }
            );
            assert_eq!(load::<State>(&dir.join("state.json")).unwrap().phase, phase);
            assert!(std::fs::read_dir(&root).unwrap().next().is_none());
        }
    }
}

#[tokio::test]
async fn empty_download_refuses_other_environment_pending_or_bound_state() {
    for phase in ["interrupted", "ready"] {
        let temp = tempfile::tempdir().unwrap();
        let (router, _) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
        let root = temp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let other = "https://zero.alayalab.ai";
        let mut state = State::new(&root, other.into());
        state.phase = phase.into();
        state.binding = Some(json!({"gameId":"game_other"}));
        state.operation = Some("aabb".into());
        save(&router.dir(&root, other).join("state.json"), &state).unwrap();
        let mut input = params();
        input["project"] = json!("project");
        input["existing"] = json!(true);
        let error = router
            .start_download(temp.path(), SERVER, &input, router.generation())
            .await
            .unwrap_err();
        assert_eq!(
            error.code,
            if phase == "ready" {
                "ALREADY_BOUND"
            } else {
                "TASK_PENDING"
            }
        );
        assert!(std::fs::read_dir(root).unwrap().next().is_none());
    }
}

#[tokio::test]
async fn empty_download_ignores_unrelated_corrupt_state_but_rejects_its_own() {
    for (corrupt_current, content) in [
        (false, "broken json"),
        (false, "{}"),
        (false, "[]"),
        (true, "broken json"),
        (true, "{}"),
        (true, "[]"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (router, _) = fixture(temp.path(), &[("index.html", b"cloud")], false, false);
        let root = temp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let corrupt = router.dir(if corrupt_current { &root } else { temp.path() }, SERVER);
        std::fs::create_dir_all(&corrupt).unwrap();
        std::fs::write(corrupt.join("state.json"), content).unwrap();
        let mut input = params();
        input["project"] = json!("project");
        input["existing"] = json!(true);
        let result = router
            .start_download(temp.path(), SERVER, &input, router.generation())
            .await;
        if corrupt_current {
            assert_eq!(result.unwrap_err().code, "STATE_READ");
            assert!(std::fs::read_dir(root).unwrap().next().is_none());
        } else {
            result.unwrap();
            assert_eq!(finished(&router, &root).await.phase, "ready");
        }
    }
}
