use super::*;
use cadre_archive::{ArchiveError, HttpResponse};

const SERVER: &str = "http://127.0.0.1:8082";
const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn uploads_require_root_gitignore_before_scanning_or_building() {
    for action in ["push", "upload"] {
        let temp = tempfile::tempdir().unwrap();
        let (sync, cloud, root, dir, mut state) = fixture(temp.path());
        let router = if action == "upload" {
            sync.help_router()
        } else {
            sync
        };
        state.action = action.into();
        let _ = std::fs::remove_file(root.join(ignore::FILE));
        std::fs::File::create(root.join("recording.webm"))
            .unwrap()
            .set_len(project::MAX_FILE + 1)
            .unwrap();
        let error = router
            .workflow(&root, &dir, &mut state, false)
            .await
            .expect_err("missing root .gitignore must block uploads");
        assert_eq!(error.code, "GITIGNORE_REQUIRED", "{action}");
        assert!(cloud.calls.lock().unwrap().is_empty());
        assert!(!dir
            .join(state.operation.as_ref().unwrap())
            .join("merged")
            .exists());
        std::fs::write(root.join(ignore::FILE), b"recording.webm\n").unwrap();
        router
            .workflow(&root, &dir, &mut state, false)
            .await
            .unwrap();
        assert_eq!(state.phase, "scope");
        let files = project::scan_scoped(
            &root,
            &state.build,
            false,
            &state.source_paths,
            &state.scope.as_ref().unwrap().rules,
        )
        .unwrap();
        assert!(files.iter().all(|file| file.path != "recording.webm"));
        assert_eq!(
            std::fs::metadata(root.join("recording.webm"))
                .unwrap()
                .len(),
            project::MAX_FILE + 1
        );
    }
}
struct NoSessions;

#[ignore = "legacy three-way merge or mandatory gitignore contract"]
#[tokio::test]
async fn prepared_help_checks_frozen_rules_before_copying_or_building() {
    let temp = tempfile::tempdir().unwrap();
    let (sync, cloud, root, dir, mut state) = fixture(temp.path());
    let router = sync.help_router();
    state.action = "upload".into();
    assert!(!router.prepare_scope(&root, &dir, &mut state).await.unwrap());
    state.phase = "scope".into();
    let revision = state.scope.as_ref().unwrap().revision.clone();
    router
        .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
        .await
        .unwrap();
    let op = operation_dir(&dir, &state).unwrap();
    save(&op.join("prepared.json"), &true).unwrap();
    std::fs::create_dir_all(op.join("merged")).unwrap();
    let error = router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap_err();
    assert_eq!(error.code, "GITIGNORE_REQUIRED");
    assert!(error.message.contains("取消本轮任务"));
    assert!(!op.join("build-work").exists());
    assert!(cloud.calls.lock().unwrap().is_empty());
}
impl crate::asset_studio::SessionWorkspaces for NoSessions {
    fn cwd_of(&self, _: &str) -> Option<String> {
        None
    }
}
pub(super) struct Cloud {
    pub(super) calls: Mutex<Vec<String>>,
    pub(super) manifest: Mutex<Value>,
    head: Mutex<Option<String>>,
    ready: AtomicBool,
    lose_reply: AtomicBool,
    advance_before_complete: AtomicBool,
    reject_import_once: AtomicBool,
    encodings: Mutex<Value>,
    first_wasm_received: AtomicBool,
    reject_gzip: Mutex<Option<&'static str>>,
    signed: AtomicBool,
    pub(super) uploads: Mutex<Vec<HttpRequest>>,
    edit: PathBuf,
    /// Advertise bundled upload; these manifest paths count as already stored.
    pub(super) bundle: Mutex<Option<Vec<&'static str>>>,
    pub(super) declared: Mutex<Value>,
    /// Chunk numbers the server reports as received for bundle 0.
    pub(super) received: Mutex<Value>,
    pub(super) fail_bundle_chunk: AtomicBool,
}
#[async_trait::async_trait]
impl HttpTransport for Cloud {
    async fn send(&self, r: HttpRequest) -> std::result::Result<HttpResponse, ArchiveError> {
        if r.method == "PUT" {
            self.uploads.lock().unwrap().push(r.clone());
        }
        if r.url.starts_with("https://storage.googleapis.com/") {
            assert!(!r
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("authorization")));
            return Ok(HttpResponse {
                status: 200,
                body: vec![],
            });
        }
        let path = r
            .url
            .strip_prefix(&format!("{SERVER}/api/desktop"))
            .unwrap();
        self.calls
            .lock()
            .unwrap()
            .push(format!("{} {path}", r.method));
        let value = match (r.method, path) {
            ("POST", "/projects") => {
                json!({"gameId":"game_source","roomPath":"/coop/castle_source"})
            }
            ("GET", "/games/game_source") => {
                json!({"head":*self.head.lock().unwrap(),"busy":false})
            }
            ("POST", "/games/game_source/imports") => {
                let manifest: Value = serde_json::from_slice(r.body.as_ref().unwrap()).unwrap();
                if self.reject_import_once.swap(false, Ordering::SeqCst)
                    || manifest.get("replaceSource").is_some()
                {
                    return Ok(HttpResponse {
                        status: 422,
                        body: serde_json::to_vec(&json!({"error": {
                            "code": "validation_error", "message": "Request validation failed",
                            "details": {"errors": [{"loc": ["body", "replaceSource"], "type": "extra_forbidden"}]}
                        }})).unwrap(),
                    });
                }
                assert!(matches!(
                    manifest["mode"].as_str(),
                    Some("source" | "playable")
                ));
                assert!(manifest["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f["kind"] == "source" && f["path"] == "index.html"));
                if manifest["mode"] == "playable" {
                    assert!(manifest["files"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|f| f["kind"] == "playable" && f["path"] == "index.html"));
                }
                *self.manifest.lock().unwrap() = manifest;
                json!({"id":"job_source","status":"uploading"})
            }
            ("GET", "/imports/job_source") => {
                if self.ready.load(Ordering::SeqCst) {
                    json!({"status":"ready","head":HEAD,"versionId":if self.manifest.lock().unwrap()["mode"] == "playable" { json!("version_web") } else { Value::Null }})
                } else {
                    let mut uploaded = json!({});
                    if self.first_wasm_received.load(Ordering::SeqCst) {
                        for (i, file) in self.manifest.lock().unwrap()["files"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .enumerate()
                        {
                            if matches!(
                                file["path"].as_str(),
                                Some("game.wasm" | "game.js" | "small.js")
                            ) {
                                uploaded[i.to_string()] = json!({"0":{"sha256":"received"}});
                            }
                        }
                    }
                    let mut value = json!({"status":"uploading","uploaded":uploaded});
                    if let Some(paths) = self.bundle.lock().unwrap().as_ref() {
                        let reusable: Vec<usize> = self.manifest.lock().unwrap()["files"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .enumerate()
                            .filter(|(_, f)| paths.contains(&f["path"].as_str().unwrap()))
                            .map(|(i, _)| i)
                            .collect();
                        value["reusable"] = json!(reusable);
                        value["bundle"] = json!({"version":1,"maxBytes":64 * 1024 * 1024,"maxFiles":2000,"chunkBytes":4 * 1024 * 1024,"encodings":["gzip","identity"]});
                    }
                    value
                }
            }
            ("POST", "/imports/job_source/bundles") => {
                let body: Value = serde_json::from_slice(r.body.as_ref().unwrap()).unwrap();
                let previous = self.declared.lock().unwrap().clone();
                assert!(
                    previous.is_null() || previous == body,
                    "bundles are declared once"
                );
                let count = body["bundles"].as_array().unwrap().len();
                *self.declared.lock().unwrap() = body;
                let received = self.received.lock().unwrap().clone();
                json!({"status":"uploading","bundles":(0..count).map(|b| json!({"received": if b == 0 { received.clone() } else { json!([]) }})).collect::<Vec<_>>()})
            }
            ("POST", p) if p.ends_with("/url") => {
                let mut value = if self.signed.load(Ordering::SeqCst) {
                    json!({"mode":"signed","url":"https://storage.googleapis.com/test"})
                } else {
                    json!({"mode":"chunks"})
                };
                if !self.encodings.lock().unwrap().is_null() {
                    value["chunkEncodings"] = self.encodings.lock().unwrap().clone();
                }
                value
            }
            ("PUT", p)
                if p.contains("/bundles/")
                    && self.fail_bundle_chunk.swap(false, Ordering::SeqCst) =>
            {
                return Ok(HttpResponse {
                    status: 503,
                    body: vec![],
                });
            }
            ("PUT", _) => {
                if r.headers
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case("content-encoding") && v == "gzip")
                {
                    if let Some(code) = self.reject_gzip.lock().unwrap().take() {
                        return Ok(HttpResponse {
                            status: if code == "unsupported_encoding" {
                                415
                            } else {
                                400
                            },
                            body: serde_json::to_vec(
                                &json!({"error":{"code":code,"message":"rejected"}}),
                            )
                            .unwrap(),
                        });
                    }
                }
                std::fs::write(&self.edit, b"edited during push").unwrap();
                json!({})
            }
            ("POST", "/imports/job_source/complete") => {
                if self.advance_before_complete.swap(false, Ordering::SeqCst) {
                    return Ok(HttpResponse { status:409, body:serde_json::to_vec(&json!({"error":{"code":"source_changed","message":"Pull latest source"}})).unwrap() });
                }
                self.ready.store(true, Ordering::SeqCst);
                if self.lose_reply.swap(false, Ordering::SeqCst) {
                    return Ok(HttpResponse {
                        status: 503,
                        body: vec![],
                    });
                }
                json!({"status":"ready","head":HEAD,"versionId":if self.manifest.lock().unwrap()["mode"] == "playable" { json!("version_web") } else { Value::Null }})
            }
            ("DELETE", "/imports/job_source") => json!({"status":"cancelled"}),
            _ => panic!(
                "unexpected {} {path}; personal upload must never download, merge or publish",
                r.method
            ),
        };
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&value).unwrap(),
        })
    }
}
pub(super) fn fixture(temp: &Path) -> (Router, Arc<Cloud>, PathBuf, PathBuf, State) {
    let root = temp.join("game");
    std::fs::create_dir_all(&root).unwrap();
    // A static Web game exercises uploads without requiring a local engine.
    std::fs::write(root.join("index.html"), b"<h1>Game</h1>").unwrap();
    std::fs::write(root.join(".env"), b"must not upload").unwrap();
    std::fs::write(root.join(ignore::FILE), b"artifacts/\n").unwrap();
    let cloud = Arc::new(Cloud {
        calls: Mutex::new(vec![]),
        manifest: Mutex::new(Value::Null),
        head: Mutex::new(None),
        ready: AtomicBool::new(false),
        lose_reply: AtomicBool::new(false),
        advance_before_complete: AtomicBool::new(false),
        reject_import_once: AtomicBool::new(false),
        encodings: Mutex::new(Value::Null),
        first_wasm_received: AtomicBool::new(false),
        reject_gzip: Mutex::new(None),
        signed: AtomicBool::new(false),
        uploads: Mutex::new(vec![]),
        edit: root.join("index.html"),
        bundle: Mutex::new(None),
        declared: Mutex::new(Value::Null),
        received: Mutex::new(json!([])),
        fail_bundle_chunk: AtomicBool::new(false),
    });
    let auth = StudioAuthorizer::new(
        Arc::new(NoSessions),
        Arc::new(cadre_fs::FsAuthorizer::new(
            cadre_fs::FsRootSources::new().build(),
            Arc::new(|_| Some(Role::Owner)),
        )),
    );
    let mut router = Router::new(auth, temp.join("daemon"));
    // Test advisory failure without launching Node or Chrome on any platform.
    Arc::get_mut(&mut router.0).unwrap().fail_language_probe = true;
    *router.0.capture_result.lock().unwrap() = Some(Ok(screenshot_tests::frame()));
    Arc::get_mut(&mut router.0).unwrap().http = cloud.clone();
    router
        .put_secret(SERVER, "token", Some("test-token".into()))
        .unwrap();
    let dir = router.dir(&root, SERVER);
    let mut state = State::new(&root, SERVER.into());
    state.action = "push".into();
    state.ignore_supported = true;
    state.operation = Some(uuid::Uuid::new_v4().simple().to_string());
    (router, cloud, root, dir, state)
}

pub(super) async fn confirm_upload(router: &Router, root: &Path, dir: &Path, state: &mut State) {
    state.ignore_supported = true;
    router.workflow(root, dir, state, false).await.unwrap();
    assert_eq!(state.phase, "scope");
    let revision = state.scope.as_ref().unwrap().revision.clone();
    router
        .confirm_scope(root, dir, state, &json!({"revision":revision}))
        .await
        .unwrap();
}

#[tokio::test]
async fn screenshot_failure_blocks_every_upload_then_recapture_and_restart_keep_frozen_source() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    confirm_upload(&router, &root, &dir, &mut state).await;
    *router.0.capture_result.lock().unwrap() = Some(Err("Loading layer is still visible".into()));
    cloud.calls.lock().unwrap().clear();
    let error = router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap_err();
    assert_eq!(error.code, "SCREENSHOT_FAILED");
    assert!(cloud.calls.lock().unwrap().is_empty());
    assert!(state.server_job.is_none());
    assert!(state.binding.is_none());
    let operation = state.operation.clone();
    let op = operation_dir(&dir, &state).unwrap();
    let frozen = std::fs::read(op.join("playable/index.html")).unwrap();
    std::fs::write(root.join("index.html"), "new local changes").unwrap();
    state.phase = "interrupted".into();
    save(&dir.join("state.json"), &state).unwrap();
    let mut restarted: State = load(&dir.join("state.json")).unwrap();
    *router.0.capture_result.lock().unwrap() = Some(Ok(screenshot_tests::frame()));
    router.recapture(&dir, &mut restarted).await.unwrap();
    assert_eq!(restarted.phase, "screenshot-ready");
    assert!(
        cloud.calls.lock().unwrap().is_empty(),
        "recapture must wait for upload"
    );
    assert_eq!(
        std::fs::read(op.join("playable/index.html")).unwrap(),
        frozen
    );
    assert_eq!(
        std::fs::read(root.join("index.html")).unwrap(),
        b"new local changes"
    );
    // A successful retry must use the existing receipt, not run another capture.
    *router.0.capture_result.lock().unwrap() = Some(Err("should not capture again".into()));
    router
        .workflow(&root, &dir, &mut restarted, true)
        .await
        .unwrap();
    assert_eq!(restarted.phase, "ready");
    assert_eq!(restarted.operation, operation);
    let manifest = cloud.manifest.lock().unwrap();
    let references: Vec<_> = manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["kind"] == "reference")
        .collect();
    assert_eq!(references.len(), 1);
    assert_eq!(references[0]["path"], "promo/screenshot.png");
    let bytes = std::fs::read(op.join("reference/promo/screenshot.png")).unwrap();
    assert_eq!(references[0]["sha256"], project::digest(&bytes));
    assert_eq!(
        restarted.last_push.as_ref().unwrap()["versionId"],
        "version_web"
    );
}

#[tokio::test]
async fn stale_screenshot_and_changed_snapshot_cannot_reach_import_creation() {
    for corruption in ["old-operation", "png", "source", "playable"] {
        let temp = tempfile::tempdir().unwrap();
        let (router, cloud, root, dir, mut state) = fixture(temp.path());
        confirm_upload(&router, &root, &dir, &mut state).await;
        *router.0.capture_result.lock().unwrap() = Some(Err("not yet".into()));
        assert!(router
            .workflow(&root, &dir, &mut state, true)
            .await
            .is_err());
        let op = operation_dir(&dir, &state).unwrap();
        *router.0.capture_result.lock().unwrap() = Some(Ok(screenshot_tests::frame()));
        router.recapture(&dir, &mut state).await.unwrap();
        match corruption {
            "old-operation" => {
                let mut receipt: Value = load(&op.join("screenshot.json")).unwrap();
                receipt["operationId"] = json!("old-version");
                save(&op.join("screenshot.json"), &receipt).unwrap();
            }
            "png" => std::fs::write(
                op.join("reference/promo/screenshot.png"),
                b"\x89PNG\r\n\x1a\n",
            )
            .unwrap(),
            "source" => std::fs::write(op.join("merged/index.html"), b"changed").unwrap(),
            _ => std::fs::write(op.join("playable/index.html"), b"changed").unwrap(),
        }
        *router.0.capture_result.lock().unwrap() = Some(Err("capture unavailable".into()));
        cloud.calls.lock().unwrap().clear();
        assert!(
            router
                .workflow(&root, &dir, &mut state, true)
                .await
                .is_err(),
            "{corruption}"
        );
        assert!(cloud.calls.lock().unwrap().is_empty(), "{corruption}");
    }
}

#[tokio::test]
async fn a_source_promo_image_cannot_replace_the_new_playable_reference() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    std::fs::create_dir_all(root.join("promo")).unwrap();
    std::fs::write(root.join("promo/screenshot.png"), b"old version screenshot").unwrap();
    confirm_upload(&router, &root, &dir, &mut state).await;
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    let manifest = cloud.manifest.lock().unwrap();
    let files = manifest["files"].as_array().unwrap();
    assert!(files
        .iter()
        .any(|f| f["kind"] == "source" && f["path"] == "promo/screenshot.png"));
    assert!(!files
        .iter()
        .any(|f| f["kind"] == "playable" && f["path"] == "promo/screenshot.png"));
    assert!(files
        .iter()
        .any(|f| f["kind"] == "reference"
            && f["sha256"] == project::digest(&screenshot_tests::frame())));
    assert_eq!(
        std::fs::read(root.join("promo/screenshot.png")).unwrap(),
        b"old version screenshot"
    );
}

#[tokio::test]
async fn upload_gzip_negotiates_each_destination_and_preserves_snapshot_bytes() {
    use std::io::Read;
    for (encodings, signed, resumed) in [
        (Value::Null, false, false),
        (Value::Null, true, false),
        (json!(["br"]), false, false),
        (json!(["gzip"]), false, false),
        (json!(["gzip"]), true, false),
        (json!(["br", "gzip"]), false, true),
        (json!(["gzip"]), true, true),
    ] {
        let supported = !encodings.is_null() && encodings != json!(["br"]);
        let temp = tempfile::tempdir().unwrap();
        let (router, cloud, root, dir, mut state) = fixture(temp.path());
        *cloud.encodings.lock().unwrap() = encodings;
        cloud.first_wasm_received.store(resumed, Ordering::SeqCst);
        cloud.signed.store(signed, Ordering::SeqCst);
        let wasm = [b"\0asm".as_slice(), &vec![42; 4 * 1024 * 1024 + 2000]].concat();
        std::fs::write(root.join("game.wasm"), &wasm).unwrap();
        let script = b"const value = 123;\n".repeat(10000);
        std::fs::write(root.join("game.js"), &script).unwrap();
        let small = b"const x = 1;\n".repeat(1000);
        std::fs::write(root.join("small.js"), &small).unwrap();
        // Random bytes are already incompressible; preserve the signed route when available.
        use sha2::{Digest, Sha256};
        let packed: Vec<u8> = (0..256_u32)
            .flat_map(|i| Sha256::digest(i.to_le_bytes()))
            .collect();
        std::fs::write(root.join("packed.bin"), &packed).unwrap();
        confirm_upload(&router, &root, &dir, &mut state).await;
        router
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap();
        assert_eq!(state.phase, "ready");
        let check = state
            .language_check
            .as_ref()
            .expect("upload keeps the advisory result");
        assert_eq!(Some(&check.operation_id), state.operation.as_ref());
        assert!(
            check.error.is_some(),
            "a failed probe must not prevent upload"
        );
        assert_eq!(std::fs::read(root.join("game.wasm")).unwrap(), wasm);
        let manifest = cloud.manifest.lock().unwrap();
        let uploads = cloud.uploads.lock().unwrap();
        let encoded: Vec<_> = uploads
            .iter()
            .filter(|r| {
                r.headers
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case("content-encoding") && v == "gzip")
            })
            .collect();
        assert_eq!(
            encoded.len(),
            if supported {
                if resumed {
                    3
                } else {
                    7 + if signed { 0 } else { 2 }
                }
            } else {
                0
            }
        );
        let screenshot = screenshot_tests::frame();
        for request in &encoded {
            assert!(request.url.starts_with(SERVER));
            assert!(request
                .headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v == "Bearer test-token"));
            let parts: Vec<_> = request.url.split('/').collect();
            let index: usize = parts[parts.len() - 3].parse().unwrap();
            let chunk: usize = parts.last().unwrap().parse().unwrap();
            let file = &manifest["files"][index];
            let original = if file["kind"] == "reference" {
                &screenshot
            } else if file["path"] == "game.wasm" {
                &wasm
            } else if file["path"] == "small.js" {
                &small
            } else {
                &script
            };
            let offset = chunk * 4 * 1024 * 1024;
            let raw = &original[offset..original.len().min(offset + 4 * 1024 * 1024)];
            let body = request.body.as_ref().unwrap();
            let mut decoded = Vec::new();
            flate2::read::GzDecoder::new(body.as_slice())
                .read_to_end(&mut decoded)
                .unwrap();
            assert_eq!(decoded, raw);
            assert!(body.len() < raw.len() / 10);
            assert_eq!(file["sha256"], project::digest(original));
        }
        if signed {
            assert_eq!(
                uploads
                    .iter()
                    .any(|r| r.url.starts_with("https://storage.googleapis.com/")
                        && r.body.as_ref() == Some(&small)),
                !resumed
            );
            assert!(uploads
                .iter()
                .any(|r| r.url.starts_with("https://storage.googleapis.com/")
                    && r.body.as_ref() == Some(&packed)));
        }
        assert!(uploads
            .iter()
            .filter(|r| r.body.as_ref() == Some(&packed))
            .all(|r| !r
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-encoding"))));
        if resumed {
            for (index, file) in manifest["files"].as_array().unwrap().iter().enumerate() {
                if matches!(file["path"].as_str(), Some("game.js" | "small.js")) {
                    assert!(!uploads
                        .iter()
                        .any(|r| r.url.contains(&format!("/files/{index}/chunks/"))));
                }
            }
            assert!(!uploads.iter().any(|r| r.body.as_ref() == Some(&script)));
        }
    }
}

#[tokio::test]
async fn upload_gzip_retries_identity_only_for_unsupported_encoding_or_old_chunk_validation() {
    for code in ["invalid_chunk", "unsupported_encoding", "invalid_gzip"] {
        for signed in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (router, cloud, root, dir, mut state) = fixture(temp.path());
            *cloud.encodings.lock().unwrap() = json!(["gzip"]);
            *cloud.reject_gzip.lock().unwrap() = Some(code);
            cloud.signed.store(signed, Ordering::SeqCst);
            let raw = vec![
                42;
                if signed {
                    180_000
                } else {
                    4 * 1024 * 1024 + 5000
                }
            ];
            std::fs::write(root.join("game.js"), &raw).unwrap();
            std::fs::write(root.join("later.js"), b"x".repeat(180_000)).unwrap();
            confirm_upload(&router, &root, &dir, &mut state).await;
            let result = router.workflow(&root, &dir, &mut state, true).await;
            let uploads = cloud.uploads.lock().unwrap();
            let index = uploads
                .iter()
                .position(|r| {
                    r.headers
                        .iter()
                        .any(|(k, _)| k.eq_ignore_ascii_case("content-encoding"))
                })
                .unwrap();
            if code == "invalid_gzip" {
                assert_eq!(result.unwrap_err().code, code);
                assert_eq!(uploads.len(), index + 1);
            } else {
                result.unwrap();
                assert_eq!(state.phase, "ready");
                assert_eq!(uploads[index].url, uploads[index + 1].url);
                assert_eq!(
                    uploads[index + 1].body.as_ref().unwrap(),
                    &raw[..raw.len().min(4 * 1024 * 1024)]
                );
                assert!(!uploads[index + 1]
                    .headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("content-encoding")));
                if !signed {
                    assert!(uploads[index + 2].url.ends_with("/chunks/1"));
                    assert_eq!(
                        uploads[index + 2].body.as_ref().unwrap(),
                        &raw[4 * 1024 * 1024..]
                    );
                    assert!(!uploads[index + 2]
                        .headers
                        .iter()
                        .any(|(k, _)| k.eq_ignore_ascii_case("content-encoding")));
                }
                let manifest = cloud.manifest.lock().unwrap();
                let later = manifest["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .position(|f| f["kind"] == "source" && f["path"] == "later.js")
                    .unwrap();
                assert!(uploads.iter().any(|r| r
                    .url
                    .ends_with(&format!("/files/{later}/chunks/0"))
                    && r.headers
                        .iter()
                        .any(|(k, _)| k.eq_ignore_ascii_case("content-encoding"))));
            }
        }
    }
}

#[tokio::test]
async fn personal_upload_builds_frozen_web_snapshot_without_writing_back() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    confirm_upload(&router, &root, &dir, &mut state).await;
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    assert_eq!(state.head.as_deref(), Some(HEAD));
    assert_eq!(state.last_push.as_ref().unwrap()["head"], HEAD);
    assert!(state.server_job.is_none());
    assert_eq!(
        std::fs::read(root.join("index.html")).unwrap(),
        b"edited during push"
    );
    assert_eq!(
        std::fs::read(
            dir.join(state.base_snapshot.as_ref().unwrap())
                .join("index.html")
        )
        .unwrap(),
        b"<h1>Game</h1>"
    );
    assert_eq!(
        cloud.manifest.lock().unwrap()["files"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert_eq!(state.binding.as_ref().unwrap()["versionId"], "version_web");
    assert!(operation_dir(&dir, &state)
        .unwrap()
        .join("playable/index.html")
        .is_file());
    assert!(!root.join(project::CONFIG).exists());
}

#[tokio::test]
async fn completed_build_is_reused_and_tampering_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _, root, dir, mut state) = fixture(temp.path());
    confirm_upload(&router, &root, &dir, &mut state).await;
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    let op = operation_dir(&dir, &state).unwrap();
    // A retry after an English check or screenshot error must not run a build
    // again. Removing its inputs makes accidental rebuilding fail this test.
    std::fs::remove_dir_all(op.join("merged")).unwrap();
    let files = router.build_playable(&dir, &mut state, &op).await.unwrap();
    assert!(files.iter().any(|file| file.path == "index.html"));
    std::fs::write(op.join("playable/index.html"), "tampered").unwrap();
    assert_eq!(
        router
            .build_playable(&dir, &mut state, &op)
            .await
            .unwrap_err()
            .code,
        "SNAPSHOT_CHANGED"
    );
}

#[tokio::test]
async fn retry_legacy_validation_failure_reuses_project_and_frozen_source() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    confirm_upload(&router, &root, &dir, &mut state).await;
    cloud.reject_import_once.store(true, Ordering::SeqCst);
    assert_eq!(
        router
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap_err()
            .code,
        "validation_error"
    );
    assert!(state.binding.is_some());
    assert!(state.server_job.is_none());

    let manifest_path = operation_dir(&dir, &state).unwrap().join("manifest.json");
    let mut manifest: Value = load(&manifest_path).unwrap();
    manifest["replaceSource"] = json!(true); // Frozen by an older client.
    save(&manifest_path, &manifest).unwrap();
    let frozen = std::fs::read(&manifest_path).unwrap();
    std::fs::write(root.join("index.html"), b"edited before retry").unwrap();
    let mut restarted: State = load(&dir.join("state.json")).unwrap();
    router
        .workflow(&root, &dir, &mut restarted, true)
        .await
        .unwrap();

    assert_eq!(restarted.phase, "ready");
    assert_eq!(std::fs::read(&manifest_path).unwrap(), frozen);
    manifest.as_object_mut().unwrap().remove("replaceSource");
    assert_eq!(*cloud.manifest.lock().unwrap(), manifest);
    assert_eq!(
        std::fs::read(
            dir.join(restarted.base_snapshot.unwrap())
                .join("index.html")
        )
        .unwrap(),
        b"<h1>Game</h1>"
    );
    let calls = cloud.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.as_str() == "POST /projects")
            .count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.as_str() == "POST /games/game_source/imports")
            .count(),
        2
    );
}

#[tokio::test]
async fn uncertain_completion_reconciles_original_job_after_restart_without_resubmitting() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    confirm_upload(&router, &root, &dir, &mut state).await;
    cloud.lose_reply.store(true, Ordering::SeqCst);
    // Interrupt after the server receives completion, independent of preparation time.
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::select! {
            result = router.workflow(&root, &dir, &mut state, true) => panic!("expected pending completion, got {result:?}"),
            _ = async {
                while !cloud.ready.load(Ordering::SeqCst) {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            } => {}
        }
    }).await.unwrap();
    assert_eq!(state.server_status.as_deref(), Some("uploading"));
    let mut restarted: State = load(&dir.join("state.json")).unwrap();
    router
        .workflow(&root, &dir, &mut restarted, true)
        .await
        .unwrap();
    assert_eq!(restarted.phase, "ready");
    let calls = cloud.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.as_str() == "POST /games/game_source/imports")
            .count(),
        1
    );
    assert_eq!(calls.iter().filter(|c| c.ends_with("/complete")).count(), 1);
    assert_eq!(
        std::fs::read(root.join("index.html")).unwrap(),
        b"edited during push"
    );
}

#[tokio::test]
async fn cloud_change_stops_push_before_any_remote_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    state.binding = Some(json!({"gameId":"game_source"}));
    *cloud.head.lock().unwrap() = Some(HEAD.into());
    let error = router
        .workflow(&root, &dir, &mut state, false)
        .await
        .unwrap_err();
    assert_eq!(error.code, "SOURCE_CHANGED");
    assert_eq!(*cloud.calls.lock().unwrap(), vec!["GET /games/game_source"]);
    assert_eq!(
        std::fs::read(root.join("index.html")).unwrap(),
        b"<h1>Game</h1>"
    );
}

#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "Gear Zero Sync is macOS-only; its Unix semantics fail on Windows, see #783"
)]
async fn failed_build_never_uploads_stale_local_output() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    std::fs::write(
        root.join("package.json"),
        br#"{"name":"failed-build","version":"1.0.0","scripts":{"build":"exit 73"}}"#,
    )
    .unwrap();
    std::fs::write(root.join("package-lock.json"), br#"{"name":"failed-build","version":"1.0.0","lockfileVersion":3,"packages":{"":{"name":"failed-build","version":"1.0.0"}}}"#).unwrap();
    std::fs::create_dir(root.join("dist")).unwrap();
    std::fs::write(root.join("dist/index.html"), "<h1>Stale Web game</h1>").unwrap();
    confirm_upload(&router, &root, &dir, &mut state).await;
    let error = router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap_err();
    assert_eq!(error.code, "BUILD_FAILED");
    assert!(cloud.calls.lock().unwrap().is_empty());
    assert!(state.binding.is_none());
    assert_eq!(
        std::fs::read_to_string(root.join("dist/index.html")).unwrap(),
        "<h1>Stale Web game</h1>"
    );
}

#[tokio::test]
async fn first_source_push_confirms_rules_preserves_git_index_and_ignored_files() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    std::fs::write(root.join(".gitignore"), "ignored.bin\n").unwrap();
    std::fs::write(root.join("ignored.bin"), "keep local bytes").unwrap();
    assert!(cadre_process::command("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap()
        .success());
    assert!(cadre_process::command("git")
        .args(["add", "index.html"])
        .current_dir(&root)
        .status()
        .unwrap()
        .success());
    let index = std::fs::read(root.join(".git/index")).unwrap();
    state.ignore_supported = true;
    router
        .workflow(&root, &dir, &mut state, false)
        .await
        .unwrap();
    assert_eq!(state.phase, "scope");
    assert!(cloud.calls.lock().unwrap().is_empty());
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
    assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(
        std::fs::read_to_string(root.join("ignored.bin")).unwrap(),
        "keep local bytes"
    );
    assert_eq!(
        std::fs::read_to_string(root.join(".gitignore")).unwrap(),
        "ignored.bin\n"
    );
    assert!(cloud.manifest.lock().unwrap()["files"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["path"] != "ignored.bin" && !f["path"].as_str().unwrap().starts_with(".git/")));
}

#[tokio::test]
async fn source_change_at_complete_releases_rejected_job_and_preserves_local_edits() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    confirm_upload(&router, &root, &dir, &mut state).await;
    cloud.advance_before_complete.store(true, Ordering::SeqCst);
    assert_eq!(
        router
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap_err()
            .code,
        "SOURCE_CHANGED"
    );
    assert!(state.server_job.is_none());
    assert_eq!(state.server_status.as_deref(), Some("failed"));
    assert!(state.upload_conflict);
    cloud.calls.lock().unwrap().clear();
    assert_eq!(
        router
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap_err()
            .code,
        "SOURCE_CHANGED"
    );
    assert!(
        cloud.calls.lock().unwrap().is_empty(),
        "a stale base must not create another import"
    );
    assert!(state.last_push.is_none());
    assert_eq!(
        std::fs::read(root.join("index.html")).unwrap(),
        b"edited during push"
    );
}

#[tokio::test]
async fn missing_web_entry_blocks_sync_before_creating_cloud_project() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    std::fs::remove_file(root.join("index.html")).unwrap();
    std::fs::write(root.join("README.md"), "No Web export yet").unwrap();
    confirm_upload(&router, &root, &dir, &mut state).await;
    let error = router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap_err();
    assert_eq!(error.code, "PLAYABLE_MISSING");
    assert!(cloud.calls.lock().unwrap().is_empty());
    assert!(state.binding.is_none());
    assert!(state.server_job.is_none());
}

#[tokio::test]
async fn invalid_godot_web_config_blocks_sync_before_remote_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    std::fs::write(root.join("project.godot"), "config_version=5").unwrap();
    confirm_upload(&router, &root, &dir, &mut state).await;
    let error = router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap_err();
    assert_eq!(error.code, "GODOT_WEB_CONFIG");
    assert!(cloud.calls.lock().unwrap().is_empty());
    assert!(state.binding.is_none());
}

#[tokio::test]
async fn old_source_only_operations_resume_the_original_manifest_without_screenshot() {
    for existing_job in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (router, cloud, root, dir, mut state) = fixture(temp.path());
        confirm_upload(&router, &root, &dir, &mut state).await;
        *router.0.capture_result.lock().unwrap() = Some(Err("capture unavailable".into()));
        assert!(router
            .workflow(&root, &dir, &mut state, true)
            .await
            .is_err());
        let path = operation_dir(&dir, &state).unwrap().join("manifest.json");
        let mut manifest: Value = load(&path).unwrap();
        manifest["mode"] = json!("source");
        manifest.as_object_mut().unwrap().remove("sourceIgnore");
        state.scope = None;
        state.ignore_supported = false;
        manifest["files"]
            .as_array_mut()
            .unwrap()
            .retain(|f| f["kind"] == "source");
        save(&path, &manifest).unwrap();
        let op = path.parent().unwrap();
        for marker in ["screenshot-required.json", "frozen-source.json"] {
            std::fs::remove_file(op.join(marker)).unwrap();
        }
        std::fs::remove_dir_all(op.join("playable")).unwrap();
        state.screenshot = None;
        state.phase = "interrupted".into();
        if existing_job {
            state.binding = Some(json!({"gameId":"game_source"}));
            state.server_job = Some("job_source".into());
            *cloud.manifest.lock().unwrap() = manifest.clone();
        }
        save(&dir.join("state.json"), &state).unwrap();
        let mut state: State = load(&dir.join("state.json")).unwrap();
        let original = std::fs::read(&path).unwrap();
        router
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap();
        assert_eq!(state.phase, "ready");
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(*cloud.manifest.lock().unwrap(), manifest);
        assert!(state.last_push.as_ref().unwrap()["versionId"].is_null());
    }
}

#[tokio::test]
async fn retry_checks_all_web_files_before_any_upload() {
    for remove in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (router, cloud, root, dir, mut state) = fixture(temp.path());
        std::fs::write(root.join("game.js"), "original").unwrap();
        confirm_upload(&router, &root, &dir, &mut state).await;
        cloud.reject_import_once.store(true, Ordering::SeqCst);
        assert!(router
            .workflow(&root, &dir, &mut state, true)
            .await
            .is_err());
        let op = operation_dir(&dir, &state).unwrap();
        if remove {
            std::fs::remove_file(op.join("playable/game.js")).unwrap();
        } else {
            std::fs::write(op.join("playable/game.js"), "changed").unwrap();
        }
        cloud.calls.lock().unwrap().clear();
        let error = router
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap_err();
        assert_eq!(error.code, "SNAPSHOT_CHANGED");
        assert!(cloud.calls.lock().unwrap().is_empty());
    }
}

#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "Gear Zero Sync is macOS-only; its Unix semantics fail on Windows, see #783"
)]
async fn successful_build_command_cannot_reuse_tracked_old_web_output() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    std::fs::write(
        root.join("package.json"),
        br#"{"name":"no-output","version":"1.0.0","scripts":{"build":"exit 0"}}"#,
    )
    .unwrap();
    std::fs::write(root.join("package-lock.json"), br#"{"name":"no-output","version":"1.0.0","lockfileVersion":3,"packages":{"":{"name":"no-output","version":"1.0.0"}}}"#).unwrap();
    std::fs::create_dir(root.join("dist")).unwrap();
    std::fs::write(root.join("dist/index.html"), "<h1>Old output</h1>").unwrap();
    state.source_paths.insert("dist/index.html".into());
    confirm_upload(&router, &root, &dir, &mut state).await;
    let error = router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap_err();
    assert_eq!(
        error.code,
        "PLAYABLE_MISSING",
        "{error:?}\nGear Zero build log:\n{}",
        state.log.join("\n")
    );
    assert!(cloud.calls.lock().unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(root.join("dist/index.html")).unwrap(),
        "<h1>Old output</h1>"
    );
}

#[tokio::test]
async fn fresh_bound_upload_marks_capture_before_import_and_never_replaces_a_legacy_job() {
    let temp = tempfile::tempdir().unwrap();
    let (router, cloud, root, dir, mut state) = fixture(temp.path());
    confirm_upload(&router, &root, &dir, &mut state).await;
    state.binding = Some(json!({"gameId":"game_source"}));
    *router.0.capture_result.lock().unwrap() = Some(Err("must capture before import".into()));
    cloud.calls.lock().unwrap().clear();
    assert_eq!(
        router
            .workflow(&root, &dir, &mut state, true)
            .await
            .unwrap_err()
            .code,
        "SCREENSHOT_FAILED"
    );
    let op = operation_dir(&dir, &state).unwrap();
    assert!(op.join("screenshot-required.json").exists());
    assert!(cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|call| call.starts_with("GET")));
    *router.0.capture_result.lock().unwrap() = Some(Ok(screenshot_tests::frame()));
    router
        .workflow(&root, &dir, &mut state, true)
        .await
        .unwrap();
    assert_eq!(state.phase, "ready");
    let calls = cloud.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|call| *call == "POST /games/game_source/imports")
            .count(),
        1
    );
    assert!(!calls
        .iter()
        .any(|call| call.starts_with("DELETE") || call == "POST /projects"));
}
