use super::*;

pub(super) fn frame() -> Vec<u8> {
    frame_with_seed(0)
}

pub(super) fn frame_with_seed(seed: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 1280, 720);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        // Stored, not compressed: the upload tests depend on this fixture being a megabyte-scale
        // file (it takes the chunked, gzip-negotiated route). png 0.17's default happened to
        // produce that (2.77 MB); 0.18's default squeezes the same pixels to 4 KB, which moves it
        // into the small-file route and changes what those tests count. Say it outright.
        encoder.set_compression(png::Compression::NoCompression);
        let mut writer = encoder.write_header().unwrap();
        let data: Vec<u8> = (0..1280 * 720 * 3)
            .map(|i| ((i * 73 + i / 1280 + seed) % 256) as u8)
            .collect();
        writer.write_image_data(&data).unwrap();
    }
    bytes
}

#[test]
fn screenshot_requires_full_png_decoding_and_exact_dimensions() {
    let valid = frame();
    screenshot::validate_png(&valid).unwrap();
    for bad in [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        valid[..valid.len() / 2].to_vec(),
        vec![0; 8 * 1024 * 1024 + 1],
    ] {
        assert_eq!(
            screenshot::validate_png(&bad).unwrap_err().code,
            "SCREENSHOT_INVALID"
        );
    }
    let mut wrong = valid;
    wrong[19] ^= 1;
    assert!(screenshot::validate_png(&wrong).is_err());
}

pub(super) fn certify(state: &State, op: &Path, manifest: &mut Value) {
    let bytes = frame();
    std::fs::create_dir_all(op.join("reference/promo")).unwrap();
    std::fs::write(op.join("reference/promo/screenshot.png"), &bytes).unwrap();
    manifest["files"].as_array_mut().unwrap().push(json!({"kind":"reference","path":"promo/screenshot.png","size":bytes.len(),"sha256":project::digest(&bytes)}));
    save(&op.join("screenshot.json"), &json!({"operationId":state.operation,"fingerprint":screenshot::fingerprint(manifest).unwrap(),"sha256":project::digest(&bytes)})).unwrap();
}

#[test]
fn replacement_replays_the_recorded_request_or_strips_legacy_local_only_fields() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = json!({"operationId":"same-operation","replaceSource":true,"files":[]});
    let wire = json!({"operationId":"same-operation","files":[]});
    assert_eq!(
        screenshot::original_request(temp.path(), &manifest).unwrap(),
        wire
    );
    save(&temp.path().join("registered.json"), &wire).unwrap();
    let changed = json!({"operationId":"replacement-operation","files":[{"kind":"reference"}]});
    assert_eq!(
        screenshot::original_request(temp.path(), &changed).unwrap(),
        wire
    );
}

struct ImportJournalCloud {
    original: Value,
    status: Mutex<String>,
    calls: Mutex<Vec<String>>,
    lose_cancel_reply: AtomicBool,
}

#[async_trait::async_trait]
impl HttpTransport for ImportJournalCloud {
    async fn send(
        &self,
        request: HttpRequest,
    ) -> std::result::Result<cadre_archive::HttpResponse, cadre_archive::ArchiveError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{} {}", request.method, request.url));
        let value = match request.method {
            "POST" => {
                assert!(request.url.ends_with("/imports"));
                assert_eq!(
                    serde_json::from_slice::<Value>(request.body.as_ref().unwrap()).unwrap(),
                    self.original
                );
                json!({"id":"original-job","status":*self.status.lock().unwrap()})
            }
            "GET" => json!({"id":"original-job","status":*self.status.lock().unwrap()}),
            "DELETE" => {
                assert!(matches!(
                    self.status.lock().unwrap().as_str(),
                    "uploading" | "failed" | "cancelled"
                ));
                *self.status.lock().unwrap() = "cancelled".into();
                if self.lose_cancel_reply.swap(false, Ordering::SeqCst) {
                    return Ok(cadre_archive::HttpResponse {
                        status: 503,
                        body: vec![],
                    });
                }
                json!({"status":"cancelled"})
            }
            other => panic!("unexpected transfer during screenshot recovery: {other}"),
        };
        Ok(cadre_archive::HttpResponse {
            status: 200,
            body: serde_json::to_vec(&value).unwrap(),
        })
    }
}

#[tokio::test]
async fn legacy_playable_replacement_recovers_lost_cancellation_and_preserves_the_operation() {
    for retake in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (mut router, _, root, dir, mut state) = push_tests::fixture(temp.path());
        router
            .workflow(&root, &dir, &mut state, false)
            .await
            .unwrap();
        let revision = state.scope.as_ref().unwrap().revision.clone();
        router
            .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
            .await
            .unwrap();
        *router.0.capture_result.lock().unwrap() = Some(Err("freeze only".into()));
        assert!(router
            .workflow(&root, &dir, &mut state, true)
            .await
            .is_err());
        let op = operation_dir(&dir, &state).unwrap();
        let original: Value = load(&op.join("manifest.json")).unwrap();
        std::fs::remove_file(op.join("screenshot-required.json")).unwrap();
        state.binding = Some(json!({"gameId":"game_source"}));
        state.server_job = Some("original-job".into());
        let local_id = state.operation.clone();
        let cloud = Arc::new(ImportJournalCloud {
            original: original.clone(),
            status: Mutex::new("uploading".into()),
            calls: Mutex::new(vec![]),
            lose_cancel_reply: AtomicBool::new(true),
        });
        Arc::get_mut(&mut router.0).unwrap().http = cloud.clone();
        *router.0.capture_result.lock().unwrap() = Some(Ok(frame()));
        assert!(router
            .ensure_screenshot(&dir, &mut state, &op, original.clone(), false)
            .await
            .is_err());
        assert!(op.join("replace-import.json").exists());
        assert_eq!(load::<Value>(&op.join("manifest.json")).unwrap(), original);
        // Restart after DELETE took effect but before receiving its acknowledgement.
        let mut restarted: State = load(&dir.join("state.json")).unwrap();
        *router.0.capture_result.lock().unwrap() = Some(Err("capture invoked".into()));
        if retake {
            // Retake must still run the game after finishing an interrupted journal.
            let error = router
                .ensure_screenshot(&dir, &mut restarted, &op, original.clone(), true)
                .await
                .unwrap_err();
            assert_eq!(error.code, "SCREENSHOT_FAILED");
            *router.0.capture_result.lock().unwrap() = Some(Ok(frame()));
        }
        let current_manifest = load(&op.join("manifest.json")).unwrap();
        let replaced = router
            .ensure_screenshot(&dir, &mut restarted, &op, current_manifest, false)
            .await
            .unwrap();
        assert_ne!(replaced["operationId"], original["operationId"]);
        assert_eq!(restarted.operation, local_id);
        assert!(restarted.server_job.is_none());
        screenshot::validate_receipt(&restarted, &op, &replaced).unwrap();
        assert!(!op.join("replace-import.json").exists());
        assert!(op.join("screenshot-required.json").exists());
        assert_eq!(
            cloud
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| c.starts_with("DELETE"))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn lost_registration_response_reconciles_a_submitting_import_without_recapture_or_new_version(
) {
    for status in ["queued", "committing", "recovering", "ready"] {
        let temp = tempfile::tempdir().unwrap();
        let (mut router, _, _, dir, mut state) = push_tests::fixture(temp.path());
        let op = operation_dir(&dir, &state).unwrap();
        let original = json!({"mode":"playable","operationId":state.operation,"files":[]});
        save(&op.join("registered.json"), &original).unwrap();
        state.binding = Some(json!({"gameId":"game_source"}));
        let cloud = Arc::new(ImportJournalCloud {
            original: original.clone(),
            status: Mutex::new(status.into()),
            calls: Mutex::new(vec![]),
            lose_cancel_reply: AtomicBool::new(false),
        });
        Arc::get_mut(&mut router.0).unwrap().http = cloud.clone();
        *router.0.capture_result.lock().unwrap() = Some(Err("must not capture".into()));
        assert_eq!(
            router
                .ensure_screenshot(&dir, &mut state, &op, original.clone(), true)
                .await
                .unwrap(),
            original
        );
        assert_eq!(state.server_job.as_deref(), Some("original-job"));
        assert_eq!(state.server_status.as_deref(), Some(status));
        assert_eq!(cloud.calls.lock().unwrap().len(), 2); // Original create reconciliation + GET.
        assert!(!op.join("replace-import.json").exists());
    }
}

// Explicit opt-in acceptance runner. It only uses Staging, an existing user's
// desktop token, and a separately copied project under CADRE_SYNC_QA_DIR.
#[tokio::test]
#[ignore = "Requires authenticated Staging, Chrome, and an isolated Crystal Vein source copy"]
async fn staging_playable_acceptance() {
    use cadre_archive::{ArchiveError, HttpResponse};
    struct Audit {
        calls: Mutex<Vec<String>>,
        http: crate::http::DaemonHttpTransport,
    }
    #[async_trait::async_trait]
    impl HttpTransport for Audit {
        async fn send(
            &self,
            request: HttpRequest,
        ) -> std::result::Result<HttpResponse, ArchiveError> {
            self.calls.lock().unwrap().push(format!(
                "{} {}",
                request.method,
                request.url.split('?').next().unwrap()
            ));
            self.http.send(request).await
        }
    }
    const SERVER: &str = "https://zero-staging.alayalab.ai";
    let qa =
        PathBuf::from(std::env::var("CADRE_SYNC_QA_DIR").expect("isolated QA directory required"));
    let scenario = std::env::var("CADRE_SYNC_QA_SCENARIO")
        .expect("normal, fail, recapture, or retry required");
    assert!(matches!(
        scenario.as_str(),
        "normal" | "fail" | "recapture" | "retry"
    ));
    let root = qa.join(if scenario == "normal" {
        "normal"
    } else {
        "recovery"
    });
    assert!(root.join("index.html").is_file());
    assert!(!root.join(".cadre").exists());
    let temp = tempfile::tempdir().unwrap();
    let (mut router, _, _, _, _) = push_tests::fixture(temp.path());
    let inner = Arc::get_mut(&mut router.0).unwrap();
    inner.fail_language_probe = false;
    *inner.capture_result.lock().unwrap() = None;
    inner.state_dir = qa.join("daemon");
    let audit = Arc::new(Audit {
        calls: Mutex::new(vec![]),
        http: Default::default(),
    });
    inner.http = audit.clone();
    let credentials: Value = load(&PathBuf::from(
        std::env::var("CADRE_SYNC_QA_CREDENTIALS")
            .expect("existing desktop credential path required"),
    ))
    .unwrap();
    let key = format!("token-{}", project::digest(SERVER.as_bytes()));
    router
        .put_secret(
            SERVER,
            "token",
            Some(
                credentials[&key]
                    .as_str()
                    .expect("Staging token required")
                    .into(),
            ),
        )
        .unwrap();
    let dir = router.dir(&root, SERVER);
    let mut state: State = if dir.join("state.json").exists() {
        load(&dir.join("state.json")).unwrap()
    } else {
        let mut state = State::new(&root, SERVER.into());
        state.title = format!(
            "Crystal Vein - Screenshot QA {}",
            if scenario == "normal" {
                "Normal"
            } else {
                "Recovery"
            }
        );
        if let Some(p) = &mut state.presentation {
            p.title = state.title.clone();
        }
        state.action = "push".into();
        state.configured = true;
        state.ignore_supported = true;
        state.operation = Some(uuid::Uuid::new_v4().simple().to_string());
        state
    };
    assert_eq!(state.server, SERVER);
    if state.phase == "ready" {
        panic!(
            "QA operation already completed; inspect evidence instead of creating another version"
        );
    }
    let result = if scenario == "recapture" {
        router.recapture(&dir, &mut state).await
    } else {
        let mut result = router.workflow(&root, &dir, &mut state, true).await;
        if result.is_ok() && state.phase == "scope" {
            let revision = state.scope.as_ref().unwrap().revision.clone();
            router
                .confirm_scope(&root, &dir, &mut state, &json!({"revision":revision}))
                .await
                .unwrap();
            result = router.workflow(&root, &dir, &mut state, true).await;
        }
        result
    };
    if let Err(error) = &result {
        state.error = Some(error.message.clone());
        state.phase = "interrupted".into();
    }
    save(&dir.join("state.json"), &state).unwrap();
    let calls = audit.calls.lock().unwrap().clone();
    save(
        &qa.join(format!("{scenario}-evidence.json")),
        &json!({"scenario":scenario,"stateDirectory":dir,"state":state,"calls":calls}),
    )
    .unwrap();
    if scenario == "fail" {
        assert!(
            result.is_err(),
            "The intentionally unavailable screenshot worker must block upload"
        );
        assert!(state.server_job.is_none() && state.binding.is_none());
        assert!(calls.iter().all(|c| c.starts_with("GET")));
        assert_eq!(state.screenshot.as_ref().unwrap().status, "failed");
    } else {
        result.unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
        assert_eq!(
            state.phase,
            if scenario == "recapture" {
                "screenshot-ready"
            } else {
                "ready"
            }
        );
        if scenario == "recapture" {
            assert!(calls.is_empty());
        } else {
            assert!(state.last_push.as_ref().unwrap()["versionId"]
                .as_str()
                .is_some_and(|s| !s.is_empty()));
        }
    }
}
