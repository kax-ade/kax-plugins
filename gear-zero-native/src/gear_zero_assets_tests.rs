use super::*;
use cadre_archive::{ArchiveError, HttpRequest, HttpResponse, HttpTransport};
use cadre_protocol::generated::{DaemonEvent, PluginContextRef};
const SERVER: &str = "http://127.0.0.1:8082";
const DATA: &[u8] = b"original asset bytes";
impl Router {
    async fn answer(
        &self,
        call: &PluginCall,
        ctx: &dyn ReplyContext,
        generation: u64,
    ) -> Result<Value> {
        self.answer_with_phase(
            call,
            ctx,
            generation,
            Arc::new(Mutex::new(ImportPhase::default())),
        )
        .await
    }
}
#[tokio::test]
async fn timeout_cancels_preparation_but_awaits_a_started_commit() {
    let phase = Arc::new(Mutex::new(ImportPhase::default()));
    let result = await_call(
        std::future::pending::<Result<()>>(),
        phase.clone(),
        Duration::ZERO,
    )
    .await;
    assert_eq!(result.unwrap_err().code, "DOWNLOAD_TIMEOUT");
    assert_eq!(begin_commit(&phase).unwrap_err().code, "DOWNLOAD_TIMEOUT");

    let phase = Arc::new(Mutex::new(ImportPhase::default()));
    let worker_phase = phase.clone();
    let result = await_call(
        async move {
            begin_commit(&worker_phase)?;
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok("file committed")
        },
        phase,
        Duration::from_millis(1),
    )
    .await;
    assert_eq!(result.unwrap(), "file committed");
}
struct NoSessions;
impl crate::asset_studio::SessionWorkspaces for NoSessions {
    fn cwd_of(&self, _: &str) -> Option<String> {
        None
    }
}
struct Wire;
impl ReplyContext for Wire {
    fn connection_id(&self) -> &str {
        "local-assets-test"
    }
    fn reply(&self, _: DaemonEvent) {}
    fn supports_binary(&self) -> bool {
        true
    }
}
#[derive(Default)]
struct Cloud {
    pause: AtomicBool,
    corrupt: AtomicBool,
    fail: AtomicBool,
    reuse_paused: AtomicBool,
    denied: AtomicBool,
    generates: AtomicBool,
    price: Mutex<Option<Value>>,
    latest_price: Mutex<Option<Value>>,
    reuse: Mutex<Option<Value>>,
    latest_reuse: Mutex<Option<Value>>,
    detail_reads: AtomicU64,
    wrong_id: AtomicBool,
    asset_denied: AtomicBool,
    calls: Mutex<Vec<String>>,
    old_server: AtomicBool,
    approved: AtomicBool,
    revoked: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl HttpTransport for Cloud {
    async fn send(&self, request: HttpRequest) -> std::result::Result<HttpResponse, ArchiveError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{} {}", request.method, request.url));
        if self.revoked.load(Ordering::SeqCst) {
            return Ok(HttpResponse {
                status: 401,
                body: vec![],
            });
        }
        if self.asset_denied.load(Ordering::SeqCst) && request.url.contains("/generated-assets/") {
            return Ok(HttpResponse { status: 403, body: serde_json::to_vec(&json!({"error":{"code":"asset_forbidden","message":"This asset belongs to another account."}})).unwrap() });
        }
        let body = if request.url.ends_with("/devices/poll") {
            serde_json::to_vec(&json!({"status":if self.approved.load(Ordering::SeqCst) {"approved"} else {"pending"},"token":"gzdesktop_replaced"})).unwrap()
        } else if request.url.ends_with("/thumbnail") {
            b"RIFFwebp thumbnail".to_vec()
        } else if request.url.ends_with("/download") || request.url.ends_with("/content") {
            if self.pause.load(Ordering::SeqCst) {
                self.entered.notify_one();
                self.release.notified().await;
            }
            if self.fail.load(Ordering::SeqCst) {
                return Ok(HttpResponse {
                    status: 503,
                    body: b"unavailable".to_vec(),
                });
            }
            if self.corrupt.load(Ordering::SeqCst) {
                let mut data = DATA.to_vec();
                data[0] ^= 1;
                data
            } else {
                DATA.to_vec()
            }
        } else if request.url.ends_with("/me?libraryPurchases=1") {
            serde_json::to_vec(&json!({"id":"admin", "canBrowseGeneratedAssets":!self.denied.load(Ordering::SeqCst), "canGenerateAssets":self.generates.load(Ordering::SeqCst),
                "capabilities":{"generatedAssets":if self.old_server.load(Ordering::SeqCst) {0} else {1}}})).unwrap()
        } else {
            let read = self.detail_reads.fetch_add(1, Ordering::SeqCst);
            let price = if read > 0 {
                self.latest_price.lock().unwrap().clone()
            } else {
                None
            }
            .or_else(|| self.price.lock().unwrap().clone())
            .unwrap_or(json!(0));
            let reuse = if read > 0 {
                self.latest_reuse.lock().unwrap().clone()
            } else {
                None
            }
            .or_else(|| self.reuse.lock().unwrap().clone())
            .unwrap_or(json!(!self.reuse_paused.load(Ordering::SeqCst)));
            serde_json::to_vec(&json!({"assetId":if self.wrong_id.load(Ordering::SeqCst) { "genasset_wrong" } else { "genasset_one" },"downloadCoinCost":price,"sizeBytes":DATA.len(),"sha256":digest(DATA),"filename":"genasset_one.glb","mime":"model/gltf-binary","reuseEnabled":reuse})).unwrap()
        };
        Ok(HttpResponse { status: 200, body })
    }
}
async fn fixture(root: &Path) -> (Router, Arc<Cloud>) {
    let cloud = Arc::new(Cloud::default());
    let granted = root.to_string_lossy().into_owned();
    let authorizer = StudioAuthorizer::new(
        Arc::new(NoSessions),
        Arc::new(cadre_fs::FsAuthorizer::new(
            cadre_fs::FsRootSources::new()
                .projects(move || vec![cadre_fs::RootSource::new("project", granted.clone())])
                .build(),
            Arc::new(|_| Some(Role::Owner)),
        )),
    );
    let client = Client {
        state_dir: root.join("daemon"),
        plugin_id: PLUGIN_ID,
        http: cloud.clone(),
        account_change_allowed: Arc::new(|_| Ok(())),
    };
    client
        .put_secret(SERVER, "token", Some("gzdesktop_test".into()))
        .unwrap();
    let router = Router::new(
        Arc::new(authorizer),
        client,
        Arc::new(tokio::sync::Mutex::new(())),
    );
    router.set_enabled(true);
    for context in [None, Some(root)] {
        router
            .answer(&call(context, "view.open", 0), &Wire, router.generation())
            .await
            .unwrap();
    }
    (router, cloud)
}
fn call(root: Option<&Path>, method: &str, view: u64) -> PluginCall {
    PluginCall {
        r#type: PluginCall::TYPE.into(),
        plugin_id: PLUGIN_ID.into(),
        contribution_id: "cadre.gear-zero-assets.editor".into(),
        instance_id: Some("test-assets".into()),
        request_id: Some("request".into()),
        method: method.into(),
        context: PluginContextRef {
            machine_id: "local".into(),
            session_id: None,
            workspace_path: root.map(|p| p.to_string_lossy().into_owned()),
        },
        params: Some(
            json!({"environment":SERVER,"viewGeneration":view,"assetId":"genasset_one","path":"assets/gear-zero/genasset_one.glb"}),
        ),
    }
}
fn canonical_workspace(path: &Path) -> std::path::PathBuf {
    std::path::PathBuf::from(cadre_fs::paths::strip_verbatim(
        &path.canonicalize().unwrap().to_string_lossy(),
    ))
}
fn write_asset(root: &Path, path: &str, bytes: &[u8]) -> Result<bool> {
    write_asset_checked(root, path, bytes, || Ok(()))
}
#[tokio::test]
async fn timed_out_import_cannot_publish_when_the_account_lock_is_released() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path());
    let (router, _) = fixture(&root).await;
    let auth = router.0.auth_lock.lock().await;
    let phase = Arc::new(Mutex::new(ImportPhase::default()));
    let import = call(Some(&root), "assets.import", 2);
    let mut operation =
        Box::pin(router.answer_with_phase(&import, &Wire, router.generation(), phase.clone()));
    tokio::select! {
        result = &mut operation => panic!("import completed while its account lock was held: {result:?}"),
        ready = tokio::time::timeout(Duration::from_secs(5), async {
            while !root.join("assets/gear-zero").exists() { tokio::time::sleep(Duration::from_millis(1)).await; }
        }) => ready.expect("worker prepared its project directory"),
    }
    let result = await_call(&mut operation, phase.clone(), Duration::from_millis(1)).await;
    assert_eq!(result.unwrap_err().code, "DOWNLOAD_TIMEOUT");
    drop(operation);
    drop(auth);
    tokio::time::timeout(Duration::from_secs(2), async {
        while Arc::strong_count(&phase) > 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        !root.join("assets").exists(),
        "no target, scratch file or empty import directories remain"
    );
}
#[test]
fn reveal_stays_in_the_authorized_project() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("asset.glb"), DATA).unwrap();
    assert_eq!(
        reveal_target(&root, "asset.glb").unwrap(),
        root.join("asset.glb").canonicalize().unwrap()
    );
    for path in ["../outside", "/etc/hosts", "missing.glb", "."] {
        assert!(reveal_target(&root, path).is_err());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc/hosts", root.join("escape.glb")).unwrap();
        assert_eq!(
            reveal_target(&root, "escape.glb").unwrap_err().code,
            "INVALID_PATH"
        );
    }
}
#[test]
fn writes_are_atomic_idempotent_and_never_follow_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path());
    assert!(write_asset(&root, "assets/one.glb", DATA).unwrap());
    assert!(!write_asset(&root, "assets/one.glb", DATA).unwrap());
    assert_eq!(
        write_asset(&root, "assets/one.glb", b"other")
            .unwrap_err()
            .code,
        "PATH_EXISTS"
    );
    assert_eq!(std::fs::read(root.join("assets/one.glb")).unwrap(), DATA);
    let outside = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), root.join("linked")).unwrap();
        assert!(write_asset(&root, "linked/escaped.glb", DATA).is_err());
        std::os::unix::fs::symlink(root.join("assets/one.glb"), root.join("file.glb")).unwrap();
        assert!(write_asset(&root, "file.glb", DATA).is_err());
    }
    #[cfg(windows)]
    {
        let status = cadre_process::command("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                root.join("linked").to_str().unwrap(),
                outside.path().to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(write_asset(&root, "linked/escaped.glb", DATA).is_err());
    }
    assert!(!outside.path().join("escaped.glb").exists());
    for path in [
        "../escape",
        "/tmp/escape",
        "a/../../escape",
        "a//b",
        "a/./b",
        "a\\b",
        ".git/config",
    ] {
        assert!(write_asset(&root, path, DATA).is_err(), "{path}");
    }
    assert!(
        write_asset_checked(&root, "assets/cancelled.glb", DATA, || Err::<(), _>(fail(
            "REQUEST_CHANGED",
            "cancelled"
        )))
        .is_err()
    );
    assert!(!root.join("assets/cancelled.glb").exists());
    assert!(
        write_asset_checked(&root, "new/nested/cancelled.glb", DATA, || Err::<(), _>(
            fail("REQUEST_CHANGED", "cancelled")
        ))
        .is_err()
    );
    assert!(
        !root.join("new").exists(),
        "failed imports remove empty directories they created"
    );
    assert_eq!(
        std::fs::read_dir(root.join("assets")).unwrap().count(),
        1,
        "no temporary files"
    );
}
#[tokio::test]
async fn import_needs_project_and_checks_hash_pause_and_connection() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path());
    let (router, cloud) = fixture(&root).await;
    assert!(router
        .answer(&call(None, "assets.detail", 1), &Wire, router.generation())
        .await
        .is_ok());
    assert!(router
        .answer(&call(None, "assets.import", 1), &Wire, router.generation())
        .await
        .is_err());
    let other = tempfile::tempdir().unwrap();
    router
        .answer(
            &call(Some(other.path()), "view.open", 0),
            &Wire,
            router.generation(),
        )
        .await
        .unwrap();
    assert!(router
        .answer(
            &call(Some(other.path()), "assets.import", 3),
            &Wire,
            router.generation()
        )
        .await
        .is_err());
    let request = call(Some(&root), "assets.import", 2);
    for flag in [&cloud.corrupt, &cloud.fail, &cloud.reuse_paused] {
        flag.store(true, Ordering::SeqCst);
        assert!(router
            .answer(&request, &Wire, router.generation())
            .await
            .is_err());
        assert!(!root.join("assets").exists());
        flag.store(false, Ordering::SeqCst);
    }
    for (flag, code) in [
        (&cloud.denied, "ASSET_ACCESS_REQUIRED"),
        (&cloud.old_server, "SERVER_UPDATE_REQUIRED"),
    ] {
        flag.store(true, Ordering::SeqCst);
        assert_eq!(
            router
                .answer(&request, &Wire, router.generation())
                .await
                .unwrap_err()
                .code,
            code
        );
        flag.store(false, Ordering::SeqCst);
    }
    assert_eq!(
        router
            .answer(&request, &Wire, router.generation())
            .await
            .unwrap()["alreadyImported"],
        false
    );
    assert_eq!(
        router
            .answer(&request, &Wire, router.generation())
            .await
            .unwrap()["alreadyImported"],
        true
    );
}
#[tokio::test]
async fn switching_environment_disabling_or_replacing_credential_cancels_pending_import() {
    for action in ["view", "disable", "credential", "disconnect"] {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical_workspace(temp.path());
        let (router, cloud) = fixture(&root).await;
        cloud.pause.store(true, Ordering::SeqCst);
        let worker = router.clone();
        let request = call(Some(&root), "assets.import", 2);
        let task =
            tokio::spawn(async move { worker.answer(&request, &Wire, worker.generation()).await });
        cloud.entered.notified().await;
        assert!(
            router.0.auth_lock.try_lock().is_ok(),
            "download must not block Sync account operations"
        );
        match action {
            "view" => {
                router
                    .answer(
                        &call(Some(&root), "view.reset", 2),
                        &Wire,
                        router.generation(),
                    )
                    .await
                    .unwrap();
            }
            "disable" => router.set_enabled(false),
            "disconnect" => router.on_disconnect(Wire.connection_id()),
            _ => router
                .0
                .client
                .put_secret(SERVER, "token", Some("gzdesktop_other".into()))
                .unwrap(),
        }
        cloud.release.notify_one();
        assert!(task.await.unwrap().is_err(), "{action}");
        assert!(!root.join("assets").exists(), "{action}");
    }
}
#[tokio::test]
async fn preview_tokens_bind_to_instance_and_view_and_can_only_be_used_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path());
    let (router, _) = fixture(&root).await;
    let value = router
        .answer(&call(None, "assets.read", 1), &Wire, router.generation())
        .await
        .unwrap();
    let mut redeem = call(None, "download", 0);
    redeem.params = Some(json!({"token":value["token"]}));
    let mut other = redeem.clone();
    other.instance_id = Some("other-panel".into());
    assert_eq!(
        router
            .answer(&other, &Wire, router.generation())
            .await
            .unwrap_err()
            .code,
        "DOWNLOAD_INVALID"
    );
    assert_eq!(
        router
            .answer(&redeem, &Wire, router.generation())
            .await
            .unwrap()["byteLength"],
        DATA.len()
    );
    assert!(router
        .answer(&redeem, &Wire, router.generation())
        .await
        .is_err());
    let value = router
        .answer(&call(None, "assets.read", 1), &Wire, router.generation())
        .await
        .unwrap();
    redeem.params = Some(json!({"token":value["token"]}));
    router
        .answer(&call(None, "view.reset", 1), &Wire, router.generation())
        .await
        .unwrap();
    assert!(router
        .answer(&redeem, &Wire, router.generation())
        .await
        .is_err());
    assert!(router
        .answer(&call(None, "assets.detail", 1), &Wire, router.generation())
        .await
        .is_err());
    let reopened = router
        .answer(&call(None, "view.open", 0), &Wire, router.generation())
        .await
        .unwrap()["viewGeneration"]
        .as_u64()
        .unwrap();
    assert!(reopened > 1);
    // A delayed close from the old iframe cannot invalidate the reopened panel.
    assert!(router
        .answer(&call(None, "view.reset", 1), &Wire, router.generation())
        .await
        .is_err());
    // Client-chosen future generations never supersede a live view.
    assert!(router
        .answer(
            &call(None, "assets.detail", reopened + 100),
            &Wire,
            router.generation()
        )
        .await
        .is_err());
    assert!(router
        .answer(
            &call(None, "assets.detail", reopened),
            &Wire,
            router.generation()
        )
        .await
        .is_ok());
}

#[tokio::test]
async fn credentials_are_shared_but_device_logins_are_independent_and_busy_auth_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path());
    let (router, cloud) = fixture(&root).await;
    let mut sync = router.0.client.clone();
    sync.plugin_id = "cadre.gear-zero-sync";
    assert_eq!(
        sync.secret(SERVER, "token"),
        router.0.client.secret(SERVER, "token")
    );
    sync.put_secret(SERVER, "device", Some("sync-device".into()))
        .unwrap();
    router
        .0
        .client
        .put_secret(SERVER, "device", Some("assets-device".into()))
        .unwrap();
    assert_eq!(
        sync.secret(SERVER, "device").as_deref(),
        Some("sync-device")
    );
    assert_eq!(
        router.0.client.secret(SERVER, "device").as_deref(),
        Some("assets-device")
    );
    let mut client = router.0.client.clone();
    client.account_change_allowed = Arc::new(|_| Err(fail("TASK_ACTIVE", "sync is running")));
    let busy = Router::new(
        router.0.authorizer.clone(),
        client,
        router.0.auth_lock.clone(),
    );
    busy.set_enabled(true);
    busy.answer(&call(None, "view.open", 0), &Wire, busy.generation())
        .await
        .unwrap();
    router
        .0
        .client
        .put_secret(SERVER, "device", Some("{}".into()))
        .unwrap();
    let auth = router.0.auth_lock.lock().await;
    assert_eq!(
        busy.answer(&call(None, "auth.poll", 1), &Wire, busy.generation())
            .await
            .unwrap()["status"],
        "pending"
    );
    drop(auth);
    cloud.approved.store(true, Ordering::SeqCst);
    for method in ["auth.start", "auth.poll", "auth.logout"] {
        assert_eq!(
            busy.answer(&call(None, method, 1), &Wire, busy.generation())
                .await
                .unwrap_err()
                .code,
            "TASK_ACTIVE"
        );
    }
    assert_eq!(
        sync.secret(SERVER, "token").as_deref(),
        Some("gzdesktop_test")
    );

    let auth = router.0.auth_lock.lock().await;
    let poll_call = call(None, "auth.poll", 1);
    let poll = router.answer(&poll_call, &Wire, router.generation());
    tokio::pin!(poll);
    assert!(tokio::time::timeout(Duration::from_millis(20), &mut poll)
        .await
        .is_err());
    drop(auth);
    assert_eq!(poll.await.unwrap()["status"], "approved");
    assert_eq!(
        sync.secret(SERVER, "token").as_deref(),
        Some("gzdesktop_replaced")
    );
}

#[tokio::test]
async fn thumbnails_and_binary_tickets_enforce_connection_and_revocation() {
    struct OtherWire(&'static str);
    impl ReplyContext for OtherWire {
        fn connection_id(&self) -> &str {
            self.0
        }
        fn reply(&self, _: DaemonEvent) {}
        fn supports_binary(&self) -> bool {
            true
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path());
    let (router, cloud) = fixture(&root).await;
    let mut read = call(None, "assets.read", 1);
    read.params.as_mut().unwrap()["thumbnail"] = json!(true);
    let value = router
        .answer(&read, &Wire, router.generation())
        .await
        .unwrap();
    assert_eq!(value["mime"], "image/webp");
    let mut redeem = call(None, "download", 0);
    redeem.params = Some(json!({"token":value["token"]}));
    assert_eq!(
        router
            .answer(&redeem, &OtherWire("other-local"), router.generation())
            .await
            .unwrap_err()
            .code,
        "DOWNLOAD_INVALID"
    );
    assert_eq!(
        router
            .answer(&read, &OtherWire("relay:test"), router.generation())
            .await
            .unwrap_err()
            .code,
        "LOCAL_MAC_REQUIRED"
    );
    cloud.revoked.store(true, Ordering::SeqCst);
    assert_eq!(
        router
            .answer(&redeem, &Wire, router.generation())
            .await
            .unwrap_err()
            .code,
        "LOGIN_REQUIRED"
    );
}

#[tokio::test]
async fn generated_account_opens_known_assets_without_automatic_purchases() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path());
    let (router, cloud) = fixture(&root).await;
    cloud.denied.store(true, Ordering::SeqCst);
    cloud.generates.store(true, Ordering::SeqCst);
    let status = router
        .answer(&call(None, "status", 1), &Wire, router.generation())
        .await
        .unwrap();
    assert_eq!(status["canGenerateAssets"], true);
    for method in ["assets.list", "assets.search"] {
        assert_eq!(
            router
                .answer(&call(None, method, 1), &Wire, router.generation())
                .await
                .unwrap_err()
                .code,
            "ASSET_ACCESS_REQUIRED"
        );
    }
    let detail = router
        .answer(&call(None, "assets.detail", 1), &Wire, router.generation())
        .await
        .unwrap();
    assert_eq!(detail["assetId"], "genasset_one");
    let preview = router
        .answer(&call(None, "assets.read", 1), &Wire, router.generation())
        .await
        .unwrap();
    let mut ticket = call(None, "download", 1);
    ticket.params = Some(json!({"token":preview["token"]}));
    router
        .answer(&ticket, &Wire, router.generation())
        .await
        .unwrap();
    router
        .answer(
            &call(Some(&root), "assets.import", 2),
            &Wire,
            router.generation(),
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(root.join("assets/gear-zero/genasset_one.glb")).unwrap(),
        DATA
    );
    assert!(cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|c| !c.contains("/purchase")));
}

#[tokio::test]
async fn paid_invalid_or_paused_imports_never_download_or_write() {
    for (price, paused, expected) in [
        (json!(9), false, "PURCHASE_REQUIRED"),
        (Value::Null, false, "PRICE_UNAVAILABLE"),
        (json!(-1), false, "PRICE_UNAVAILABLE"),
        (json!(0.5), false, "PRICE_UNAVAILABLE"),
        (json!(0), true, "REUSE_PAUSED"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical_workspace(temp.path());
        let (router, cloud) = fixture(&root).await;
        *cloud.price.lock().unwrap() = Some(price);
        cloud.reuse_paused.store(paused, Ordering::SeqCst);
        assert_eq!(
            router
                .answer(
                    &call(Some(&root), "assets.import", 2),
                    &Wire,
                    router.generation()
                )
                .await
                .unwrap_err()
                .code,
            expected
        );
        assert!(!root.join("assets").exists());
        assert!(cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|c| !c.contains("/download") && !c.contains("/purchase")));
    }
}

#[tokio::test]
async fn changed_price_and_mismatched_asset_identity_cannot_commit() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path());
    let (router, cloud) = fixture(&root).await;
    *cloud.latest_price.lock().unwrap() = Some(json!(4));
    assert_eq!(
        router
            .answer(
                &call(Some(&root), "assets.import", 2),
                &Wire,
                router.generation()
            )
            .await
            .unwrap_err()
            .code,
        "PURCHASE_REQUIRED"
    );
    assert!(!root.join("assets").exists());
    cloud.wrong_id.store(true, Ordering::SeqCst);
    for method in ["assets.detail", "assets.read", "assets.import"] {
        assert_eq!(
            router
                .answer(&call(Some(&root), method, 2), &Wire, router.generation())
                .await
                .unwrap_err()
                .code,
            "SERVER_RESPONSE"
        );
    }
}

#[tokio::test]
async fn current_production_is_allowlisted_without_moving_legacy_credentials() {
    let temp = tempfile::tempdir().unwrap();
    let (router, _) = fixture(temp.path()).await;
    let client = &router.0.client;
    let current = "https://gearzero.ai";
    let legacy = "https://zero.alayalab.ai";
    assert_eq!(
        client.server_for(&json!({"environment":current})).unwrap(),
        current
    );
    for bad in [
        "https://gearzero.ai.evil.test",
        "https://gearzero.ai/path",
        "http://gearzero.ai",
        "https://user@gearzero.ai",
    ] {
        assert_eq!(
            client
                .server_for(&json!({"environment":bad}))
                .unwrap_err()
                .code,
            "SERVER_INVALID"
        );
    }
    client
        .put_secret(legacy, "token", Some("legacy".into()))
        .unwrap();
    assert_eq!(client.secret(current, "token"), None);
    client
        .put_secret(current, "token", Some("current".into()))
        .unwrap();
    assert_eq!(client.secret(legacy, "token").as_deref(), Some("legacy"));
    assert_eq!(client.secret(current, "token").as_deref(), Some("current"));
}

#[tokio::test]
async fn generation_permission_preserves_server_asset_authorization_and_revocation() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path());
    let (router, cloud) = fixture(&root).await;
    cloud.denied.store(true, Ordering::SeqCst);
    cloud.generates.store(true, Ordering::SeqCst);
    cloud.asset_denied.store(true, Ordering::SeqCst);
    for method in ["assets.detail", "assets.read", "assets.import"] {
        assert_eq!(
            router
                .answer(&call(Some(&root), method, 2), &Wire, router.generation())
                .await
                .unwrap_err()
                .code,
            "asset_forbidden"
        );
    }
    assert!(cloud
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|c| !c.contains("/download") && !c.contains("/content")));
    cloud.asset_denied.store(false, Ordering::SeqCst);
    let preview = router
        .answer(&call(None, "assets.read", 1), &Wire, router.generation())
        .await
        .unwrap();
    cloud.generates.store(false, Ordering::SeqCst);
    let mut ticket = call(None, "download", 1);
    ticket.params = Some(json!({"token":preview["token"]}));
    assert_eq!(
        router
            .answer(&ticket, &Wire, router.generation())
            .await
            .unwrap_err()
            .code,
        "ASSET_ACCESS_REQUIRED"
    );
    assert!(!root.join("assets").exists());
}

#[tokio::test]
async fn unknown_or_changed_reuse_never_imports() {
    for (initial, latest) in [
        (Value::Null, None),
        (json!(true), Some(Value::Null)),
        (json!(true), Some(json!(false))),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical_workspace(temp.path());
        let (router, cloud) = fixture(&root).await;
        *cloud.reuse.lock().unwrap() = Some(initial.clone());
        *cloud.latest_reuse.lock().unwrap() = latest;
        assert_eq!(
            router
                .answer(
                    &call(Some(&root), "assets.import", 2),
                    &Wire,
                    router.generation()
                )
                .await
                .unwrap_err()
                .code,
            "REUSE_PAUSED"
        );
        assert!(!root.join("assets").exists());
        let downloaded = cloud
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.contains("/download"));
        assert_eq!(downloaded, initial == true);
    }
}
