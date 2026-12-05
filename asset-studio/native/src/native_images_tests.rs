use super::*;
use cadre_adapter::jsonrpc::ScriptedTransport;
use std::sync::atomic::{AtomicUsize, Ordering};

struct NoNode;
impl super::super::supervisor::Launcher for NoNode {
    fn spawn(&self) -> std::io::Result<tokio::process::Child> {
        panic!("No Node service or image API may run in native tests")
    }
}
fn supervisor() -> Arc<super::super::Supervisor> {
    Arc::new(super::super::Supervisor::new(Arc::new(NoNode)))
}
fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[1, 2, 3, 255]).unwrap();
        writer.finish().unwrap();
    }
    bytes
}
struct Fake {
    home: PathBuf,
    account: &'static str,
    capable: bool,
    mode: &'static str,
    starts: AtomicUsize,
    transports: Mutex<Vec<Arc<ScriptedTransport>>>,
}
impl ImageLauncher for Fake {
    fn codex_home(&self) -> PathBuf {
        self.home.clone()
    }
    fn launch(&self, _: &Path) -> StudioResult<Arc<dyn Transport>> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        let transport = ScriptedTransport::new(None);
        self.transports.lock().unwrap().push(Arc::clone(&transport));
        let t = Arc::clone(&transport);
        let home = self.home.clone();
        let account = self.account;
        let capable = self.capable;
        let mode = self.mode;
        tokio::spawn(async move {
            let mut index = 0;
            loop {
                if !t.wrote(index + 1).await {
                    return;
                }
                let message = t.sent()[index].clone();
                index += 1;
                let Some(id) = message.get("id") else {
                    continue;
                };
                let value = match message["method"].as_str() {
                    Some("initialize") => json!({}),
                    Some("account/read") => json!({"account":{"type":account,"planType":"plus"}}),
                    Some("modelProvider/capabilities/read") => json!({"imageGeneration":capable}),
                    Some("thread/start") => {
                        assert_eq!(message["params"]["sandbox"], "read-only");
                        assert_eq!(message["params"]["approvalPolicy"], "never");
                        json!({"thread":{"id":"thread-native-image"}})
                    }
                    Some("mcpServerStatus/list") => {
                        json!({"data":if mode=="external"{vec![json!({"name":"external"})]}else{Vec::<Value>::new()},"nextCursor":null})
                    }
                    Some("turn/start") => {
                        t.feed(json!({"id":id,"result":{"turn":{"id":"turn-image"}}}));
                        if mode == "stall" {
                            continue;
                        }
                        let path = home.join("generated_images/thread-native-image/image.png");
                        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                        std::fs::write(&path, png()).unwrap();
                        let item = if mode == "limit" {
                            json!({"type":"imageGeneration","status":"failed","failure":{"type":"usageLimitExceeded","resetsAt":123}})
                        } else {
                            json!({"type":"imageGeneration","status":"completed","savedPath":if mode=="outside" {home.join("secret.png")}else{path}})
                        };
                        t.feed(json!({"method":"item/completed","params":{"threadId":"thread-native-image","turnId":"turn-image","item":item}}));
                        t.feed(json!({"method":"turn/completed","params":{"threadId":"thread-native-image","turn":{"id":"turn-image","status":"completed"}}}));
                        continue;
                    }
                    _ => continue,
                };
                t.feed(json!({"id":id,"result":value}));
            }
        });
        Ok(transport)
    }
}
fn fixture(
    account: &'static str,
    capable: bool,
    mode: &'static str,
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    Arc<Fake>,
    Arc<NativeImages>,
) {
    let temp = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let home = temp.path().join("codex");
    std::fs::create_dir(&home).unwrap();
    let home = home.canonicalize().unwrap();
    let fake = Arc::new(Fake {
        home,
        account,
        capable,
        mode,
        starts: AtomicUsize::new(0),
        transports: Mutex::new(Vec::new()),
    });
    let state = temp.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let backend = NativeImages::with_launcher(state, fake.clone());
    (temp, workspace, fake, backend)
}
async fn call(
    backend: &Arc<NativeImages>,
    workspace: &Path,
    method: &str,
    params: Value,
) -> StudioResult<Value> {
    backend
        .call(workspace.to_str().unwrap(), method, params, supervisor(), 0)
        .await
}
async fn settled(backend: &Arc<NativeImages>, workspace: &Path, id: &str) -> Value {
    for _ in 0..200 {
        let job = call(backend, workspace, "nativeImages.get", json!({"id":id}))
            .await
            .unwrap();
        if job["status"] != "running" {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!("native job failed to settle")
}
#[tokio::test]
async fn native_result_is_durable_and_explicit_placement_does_not_overwrite() {
    let (_temp, workspace, fake, backend) = fixture("chatgpt", true, "ok");
    let job = call(
        &backend,
        workspace.path(),
        "nativeImages.start",
        json!({"prompt":"one sprite","confirmed":true}),
    )
    .await
    .unwrap();
    let id = job["id"].as_str().unwrap();
    let result = settled(&backend, workspace.path(), id).await;
    assert_eq!(result["status"], "completed", "{result}");
    assert_eq!(result["result"]["width"], 1);
    let restarted = NativeImages::with_launcher(backend.root.clone(), fake.clone());
    let page = call(
        &restarted,
        workspace.path(),
        "nativeImages.read",
        json!({"id":id,"offset":0}),
    )
    .await
    .unwrap();
    assert_eq!(page["total"], png().len());
    assert!(!workspace.path().join("assets").exists());
    let placed = call(
        &restarted,
        workspace.path(),
        "nativeImages.place",
        json!({"id":id,"kind":"reference","game":""}),
    )
    .await
    .unwrap();
    let reference = placed["path"].as_str().unwrap();
    assert!(reference.starts_with("references/generated/"));
    assert!(call(
        &restarted,
        workspace.path(),
        "nativeImages.place",
        json!({"id":id,"kind":"reference"})
    )
    .await
    .is_err());
    let asset = call(
        &restarted,
        workspace.path(),
        "nativeImages.place",
        json!({"id":id,"kind":"asset"}),
    )
    .await
    .unwrap();
    assert!(asset["path"]
        .as_str()
        .unwrap()
        .starts_with("assets/imported/"));
    assert!(!workspace.path().join("assets.json").exists());
    assert_eq!(fake.starts.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn api_key_and_missing_capability_fail_before_a_turn_and_never_fall_back() {
    for (account, capable, code) in [
        ("apiKey", true, "CHATGPT_SIGN_IN_REQUIRED"),
        ("chatgpt", false, "NATIVE_IMAGES_UNAVAILABLE"),
    ] {
        let (_temp, workspace, fake, backend) = fixture(account, capable, "ok");
        let job = call(
            &backend,
            workspace.path(),
            "nativeImages.start",
            json!({"prompt":"sprite","confirmed":true}),
        )
        .await
        .unwrap();
        let result = settled(&backend, workspace.path(), job["id"].as_str().unwrap()).await;
        assert_eq!(result["code"], code);
        assert!(fake.transports.lock().unwrap()[0]
            .sent()
            .iter()
            .all(|m| m["method"] != "turn/start"));
    }
}
#[tokio::test]
async fn quota_and_outside_saved_paths_are_actionable_failures() {
    for (mode, code) in [
        ("limit", "USAGE_LIMIT_EXCEEDED"),
        ("outside", "NATIVE_IMAGE_PATH"),
    ] {
        let (_temp, workspace, _fake, backend) = fixture("chatgpt", true, mode);
        let job = call(
            &backend,
            workspace.path(),
            "nativeImages.start",
            json!({"prompt":"sprite","confirmed":true}),
        )
        .await
        .unwrap();
        let result = settled(&backend, workspace.path(), job["id"].as_str().unwrap()).await;
        assert_eq!(result["code"], code);
    }
}
#[tokio::test]
async fn cancellation_closes_native_and_restart_does_not_replay() {
    let (_temp, workspace, fake, backend) = fixture("chatgpt", true, "stall");
    let job = call(
        &backend,
        workspace.path(),
        "nativeImages.start",
        json!({"prompt":"sprite","confirmed":true}),
    )
    .await
    .unwrap();
    let id = job["id"].as_str().unwrap();
    for _ in 0..40 {
        if fake.starts.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::task::yield_now().await;
    }
    call(
        &backend,
        workspace.path(),
        "nativeImages.cancel",
        json!({"id":id}),
    )
    .await
    .unwrap();
    assert_eq!(
        settled(&backend, workspace.path(), id).await["status"],
        "cancelled"
    );
    assert!(fake.transports.lock().unwrap()[0].was_closed());
    let scope = NativeImages::scope(workspace.path().to_str().unwrap()).unwrap();
    let mut jobs = backend.load(&scope).unwrap();
    jobs[0].status = "running".into();
    backend.save(&scope, &jobs).unwrap();
    let restarted = NativeImages::with_launcher(backend.root.clone(), fake.clone());
    let result = call(
        &restarted,
        workspace.path(),
        "nativeImages.get",
        json!({"id":id}),
    )
    .await
    .unwrap();
    assert_eq!(result["status"], "interrupted");
    assert_eq!(fake.starts.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn placement_rejects_symlinks_traversal_and_changed_results() {
    let (_temp, workspace, _fake, backend) = fixture("chatgpt", true, "ok");
    let outside = tempfile::tempdir().unwrap();
    let job = call(
        &backend,
        workspace.path(),
        "nativeImages.start",
        json!({"prompt":"sprite","confirmed":true}),
    )
    .await
    .unwrap();
    let id = job["id"].as_str().unwrap();
    settled(&backend, workspace.path(), id).await;
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), workspace.path().join("assets")).unwrap();
    #[cfg(windows)]
    {
        let status = cadre_process::command("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                workspace.path().join("assets").to_str().unwrap(),
                outside.path().to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success());
    }
    assert!(call(
        &backend,
        workspace.path(),
        "nativeImages.place",
        json!({"id":id,"kind":"asset"})
    )
    .await
    .is_err());
    assert!(call(
        &backend,
        workspace.path(),
        "nativeImages.place",
        json!({"id":id,"kind":"reference","game":"../escape"})
    )
    .await
    .is_err());
    let scope = NativeImages::scope(workspace.path().to_str().unwrap()).unwrap();
    std::fs::write(
        backend
            .root
            .join(NativeImages::path(&scope, &format!("{id}/result.png"))),
        b"changed",
    )
    .unwrap();
    assert!(call(
        &backend,
        workspace.path(),
        "nativeImages.read",
        json!({"id":id})
    )
    .await
    .is_err());
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}
#[tokio::test]
async fn unconfirmed_and_cross_workspace_requests_never_launch() {
    let (_temp, workspace, fake, backend) = fixture("chatgpt", true, "ok");
    assert_eq!(
        call(
            &backend,
            workspace.path(),
            "nativeImages.start",
            json!({"prompt":"sprite"})
        )
        .await
        .unwrap_err()
        .code,
        "USAGE_CONFIRMATION_REQUIRED"
    );
    let other = tempfile::tempdir().unwrap();
    assert_eq!(
        call(
            &backend,
            other.path(),
            "nativeImages.get",
            json!({"id":uuid::Uuid::new_v4()})
        )
        .await
        .unwrap_err()
        .code,
        "JOB_NOT_FOUND"
    );
    assert_eq!(fake.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn absolute_reference_is_snapshotted_and_external_tools_block_turns() {
    for mode in ["ok", "external"] {
        let (_temp, workspace, fake, backend) = fixture("chatgpt", true, mode);
        let reference = workspace
            .path()
            .canonicalize()
            .unwrap()
            .join("reference.png");
        std::fs::write(&reference, png()).unwrap();
        let job = call(
            &backend,
            workspace.path(),
            "nativeImages.start",
            json!({"prompt":"edit sprite","confirmed":true,"referencePath":reference}),
        )
        .await
        .unwrap();
        let result = settled(&backend, workspace.path(), job["id"].as_str().unwrap()).await;
        let messages = fake.transports.lock().unwrap()[0].sent();
        let turn = messages.iter().find(|m| m["method"] == "turn/start");
        if mode == "external" {
            assert_eq!(result["code"], "NATIVE_IMAGE_TOOLS_ACTIVE");
            assert!(turn.is_none());
        } else {
            assert_eq!(result["status"], "completed");
            let input = &turn.unwrap()["params"]["input"][1];
            assert_eq!(input["type"], "localImage");
            let copied = Path::new(input["path"].as_str().unwrap());
            assert_ne!(copied, reference);
            assert_eq!(std::fs::read(copied).unwrap(), png());
        }
    }
}

#[tokio::test]
async fn readiness_does_not_hold_the_journal_lock_and_pending_cancellation_prevents_turn() {
    let (_temp, workspace, fake, backend) = fixture("chatgpt", true, "ok");
    let guard = backend.gate.lock().await;
    tokio::time::timeout(
        Duration::from_millis(300),
        call(
            &backend,
            workspace.path(),
            "nativeImages.readiness",
            json!({}),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    drop(guard);
    let transport = fake.launch(workspace.path()).unwrap();
    let mut wire = Wire::new(transport);
    wire.handshake().await.unwrap();
    let (_cancel, cancelled) = watch::channel(true);
    let error = wire
        .image(workspace.path(), &fake.home, "sprite", None, || {
            !*cancelled.borrow()
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, "CANCELLED");
    assert!(fake.transports.lock().unwrap()[1]
        .sent()
        .iter()
        .all(|m| m["method"] != "turn/start"));
}

#[tokio::test]
async fn escaped_prompts_remain_readable_and_result_slots_are_bounded() {
    let (_temp, workspace, fake, backend) = fixture("chatgpt", true, "ok");
    let scope = NativeImages::scope(workspace.path().to_str().unwrap()).unwrap();
    let jobs = (0..MAX_JOBS)
        .map(|_| Job {
            id: uuid::Uuid::new_v4().to_string(),
            prompt: "\u{1}".repeat(8000),
            status: "interrupted".into(),
            created_at: 0,
            error: None,
            code: None,
            result: None,
        })
        .collect::<Vec<_>>();
    backend.save(&scope, &jobs).unwrap();
    assert_eq!(backend.load(&scope).unwrap().len(), MAX_JOBS);
    assert_eq!(
        call(
            &backend,
            workspace.path(),
            "nativeImages.start",
            json!({"prompt":"sprite","confirmed":true})
        )
        .await
        .unwrap_err()
        .code,
        "RESULT_LIMIT"
    );
    assert_eq!(fake.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn disabled_admission_never_launches_and_discard_removes_owned_files() {
    let (_temp, workspace, fake, backend) = fixture("chatgpt", true, "ok");
    let disabled = supervisor();
    disabled.disable();
    assert_eq!(
        backend
            .call(
                workspace.path().to_str().unwrap(),
                "nativeImages.start",
                json!({"prompt":"sprite","confirmed":true}),
                disabled,
                0
            )
            .await
            .unwrap_err()
            .code,
        "PLUGIN_DISABLED"
    );
    assert_eq!(fake.starts.load(Ordering::SeqCst), 0);
    let job = call(
        &backend,
        workspace.path(),
        "nativeImages.start",
        json!({"prompt":"sprite","confirmed":true}),
    )
    .await
    .unwrap();
    let id = job["id"].as_str().unwrap();
    settled(&backend, workspace.path(), id).await;
    call(
        &backend,
        workspace.path(),
        "nativeImages.discard",
        json!({"id":id}),
    )
    .await
    .unwrap();
    let scope = NativeImages::scope(workspace.path().to_str().unwrap()).unwrap();
    assert!(!backend.root.join(NativeImages::path(&scope, id)).exists());
}

#[tokio::test]
async fn catalogue_byte_limit_does_not_block_larger_valid_references() {
    let (_temp, workspace, fake, backend) = fixture("chatgpt", true, "ok");
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_chunk(png::chunk::ChunkType(*b"caDr"), &vec![0; 4 * 1024 * 1024])
            .unwrap();
        writer.write_image_data(&[1, 2, 3, 255]).unwrap();
        writer.finish().unwrap();
    }
    files::png(&bytes).unwrap();
    let scope = NativeImages::scope(workspace.path().to_str().unwrap()).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let job = Job {
        id: id.clone(),
        prompt: "large reference".into(),
        status: "completed".into(),
        created_at: 0,
        error: None,
        code: None,
        result: Some(Image {
            bytes: bytes.len(),
            sha256: digest(&bytes),
            width: 1,
            height: 1,
        }),
    };
    backend.save(&scope, &[job]).unwrap();
    files::write(
        &backend.root,
        &NativeImages::path(&scope, &format!("{id}/result.png")),
        &bytes,
        false,
    )
    .unwrap();
    assert_eq!(
        call(
            &backend,
            workspace.path(),
            "nativeImages.place",
            json!({"id":id,"kind":"asset"})
        )
        .await
        .unwrap_err()
        .code,
        "CATALOGUE_IMAGE_LIMIT"
    );
    let placed = call(
        &backend,
        workspace.path(),
        "nativeImages.place",
        json!({"id":id,"kind":"reference"}),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(workspace.path().join(placed["path"].as_str().unwrap())).unwrap(),
        bytes
    );
    assert_eq!(fake.starts.load(Ordering::SeqCst), 0);
}

// APFS rejects non-UTF8 filenames; Linux can represent the colliding roots.
#[cfg(target_os = "linux")]
#[test]
fn distinct_non_utf8_workspace_roots_never_share_a_journal() {
    use std::os::unix::ffi::OsStringExt;
    let root = tempfile::tempdir().unwrap();
    let first = root
        .path()
        .join(std::ffi::OsString::from_vec(vec![b'a', 0xfe]));
    let second = root
        .path()
        .join(std::ffi::OsString::from_vec(vec![b'a', 0xff]));
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let one = root.path().join("one");
    let two = root.path().join("two");
    std::os::unix::fs::symlink(&first, &one).unwrap();
    std::os::unix::fs::symlink(&second, &two).unwrap();
    assert_eq!(first.to_string_lossy(), second.to_string_lossy());
    assert_ne!(
        NativeImages::scope(one.to_str().unwrap()).unwrap(),
        NativeImages::scope(two.to_str().unwrap()).unwrap()
    );
}

#[tokio::test]
async fn reviewed_subscription_revision_is_checked_before_image_turn() {
    let (_temp, workspace, fake, backend) = fixture("chatgpt", true, "ok");
    let ready = call(
        &backend,
        workspace.path(),
        "nativeImages.readiness",
        json!({}),
    )
    .await
    .unwrap();
    assert!(ready["accountRevision"].as_str().unwrap().len() == 64);
    let job = call(&backend, workspace.path(), "nativeImages.start", json!({"prompt":"one sprite","confirmed":true,"expectedAccountRevision":"different-subscription"})).await.unwrap();
    let result = settled(&backend, workspace.path(), job["id"].as_str().unwrap()).await;
    assert_eq!(result["code"], "ACCOUNT_CHANGED");
    assert!(fake
        .transports
        .lock()
        .unwrap()
        .iter()
        .all(|transport| transport
            .sent()
            .iter()
            .all(|message| message["method"] != "turn/start")));
}
