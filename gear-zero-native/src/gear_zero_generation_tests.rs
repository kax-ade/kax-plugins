//! Native fake-server tests: no provider request or production billing is performed.
use super::*;
use crate::gear_zero_operations as operations;
use cadre_archive::{ArchiveError, HttpRequest, HttpResponse, HttpTransport};
use cadre_protocol::generated::{DaemonEvent, PluginContextRef};
#[path = "gear_zero_input_runtime_tests.rs"]
mod input_runtime;
const SERVER: &str = "http://127.0.0.1:8082";
#[derive(Default)]
struct Sessions(Mutex<HashMap<String, String>>);
impl crate::asset_studio::SessionWorkspaces for Sessions {
    fn cwd_of(&self, id: &str) -> Option<String> {
        self.0.lock().unwrap().get(id).cloned()
    }
}
struct Wire {
    agent: bool,
    active: Arc<AtomicBool>,
}
static OWNER: std::sync::LazyLock<cadre_fs::CallerIdentity> =
    std::sync::LazyLock::new(|| cadre_fs::CallerIdentity {
        user_id: "owner".into(),
        name: "Owner".into(),
    });
impl ReplyContext for Wire {
    fn identity(&self) -> Option<&cadre_fs::CallerIdentity> {
        Some(&OWNER)
    }
    fn connection_id(&self) -> &str {
        "local-generation-test"
    }
    fn agent_session(&self) -> Option<&str> {
        self.agent.then_some("chat-one")
    }
    fn invocation_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
    fn reply(&self, _: DaemonEvent) {}
}
#[derive(Default)]
struct Cloud {
    posts: Mutex<Vec<Value>>,
    uploads: Mutex<Vec<Vec<u8>>>,
    fail_upload: AtomicBool,
    fail_post: AtomicBool,
    refund: AtomicBool,
    denied: AtomicBool,
    price: AtomicU64,
    oversized_capabilities: AtomicBool,
    pause_wallet: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl HttpTransport for Cloud {
    async fn send(&self, request: HttpRequest) -> std::result::Result<HttpResponse, ArchiveError> {
        let value = if request.url.ends_with("/me?libraryPurchases=1") {
            json!({"id":"account-one","name":"Owner","canGenerateAssets":!self.denied.load(Ordering::SeqCst),"capabilities":{"generatedAssets":1,"assetGenerations":1,"coinBilling":1}})
        } else if request.url.ends_with("/wallet") {
            if self.pause_wallet.swap(false, Ordering::SeqCst) {
                self.entered.notify_one();
                self.release.notified().await;
            }
            json!({"coins":100,"policyRevision":1,"generationCoinCosts":operations::OPERATIONS.iter().map(|op|(op.to_string(),json!(self.price.load(Ordering::SeqCst)))).chain([("image.generate".into(),json!(self.price.load(Ordering::SeqCst)))]).collect::<serde_json::Map<String,Value>>()})
        } else if request.url.ends_with("/asset-generations/capabilities") {
            json!({"operations":operations::OPERATIONS.iter().map(|op|json!({"operation":op,"available":true,"parameters":{"duration":{"type":"number","minimum":1,"maximum":10,"description":if self.oversized_capabilities.load(Ordering::SeqCst){"x".repeat(4000)}else{String::new()}}}})).collect::<Vec<_>>()})
        } else if request.url.contains("/asset-generations/inputs?format=")
            && request.method == "POST"
        {
            self.uploads.lock().unwrap().push(request.body.unwrap());
            if self.fail_upload.load(Ordering::SeqCst) {
                return Ok(HttpResponse {
                    status: 503,
                    body: b"upload failed".to_vec(),
                });
            }
            json!({"inputId":format!("geninput_{}",self.uploads.lock().unwrap().len())})
        } else if request.url.ends_with("/asset-generations") && request.method == "POST" {
            let body: Value = serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
            self.posts.lock().unwrap().push(body.clone());
            if self.fail_post.load(Ordering::SeqCst) {
                return Ok(HttpResponse {
                    status: 503,
                    body: b"lost reply".to_vec(),
                });
            }
            json!({"jobId":format!("genjob_{}",body["requestId"].as_str().unwrap()),"coinCost":body["expectedCoinCost"],"requestId":body["requestId"],"status":"queued"})
        } else if let Some(job) = request.url.split("/asset-generations/").nth(1) {
            json!({"jobId":job,"coinCost":10,"status":"failed","coinsRefunded":self.refund.load(Ordering::SeqCst),"assetId":"invalid","assets":[{"assetId":"invalid"},{"assetId":"genasset_output"}]})
        } else {
            panic!("unexpected request {} {}", request.method, request.url)
        };
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&value).unwrap(),
        })
    }
}
struct Fixture {
    machine: String,
    dir: tempfile::TempDir,
    router: Router,
    cloud: Arc<Cloud>,
    sessions: Arc<Sessions>,
    wire: Arc<Wire>,
}
impl Fixture {
    async fn new() -> Self {
        Self::with_roots(Vec::new()).await
    }
    async fn with_roots(extra: Vec<std::path::PathBuf>) -> Self {
        let machine = if extra.is_empty() { "local" } else { "machine" }.to_owned();
        let dir = tempfile::tempdir().unwrap();
        let root = cadre_fs::paths::strip_verbatim(
            &extra
                .first()
                .cloned()
                .unwrap_or_else(|| dir.path().to_path_buf())
                .canonicalize()
                .unwrap()
                .to_string_lossy(),
        );
        let roots = std::iter::once(root.clone())
            .chain(
                extra
                    .into_iter()
                    .map(|path| cadre_fs::paths::strip_verbatim(&path.to_string_lossy())),
            )
            .collect::<Vec<_>>();
        let sessions = Arc::new(Sessions::default());
        sessions.0.lock().unwrap().extend([
            ("chat-one".into(), root.clone()),
            ("chat-two".into(), root.clone()),
        ]);
        let fs = Arc::new(cadre_fs::FsAuthorizer::new(
            cadre_fs::FsRootSources::new()
                .projects(move || {
                    roots
                        .iter()
                        .map(|root| cadre_fs::RootSource::new("project", root.clone()))
                        .collect()
                })
                .build(),
            Arc::new(|_| Some(Role::Owner)),
        ));
        let authorizer = Arc::new(StudioAuthorizer::new(sessions.clone(), fs));
        let cloud = Arc::new(Cloud::default());
        cloud.price.store(10, Ordering::SeqCst);
        let client = Client {
            state_dir: dir.path().join("state"),
            plugin_id: PLUGIN_ID,
            http: cloud.clone(),
            account_change_allowed: Arc::new(|_| Ok(())),
        };
        client
            .put_secret(SERVER, "token", Some("gzdesktop_one".into()))
            .unwrap();
        let router = Router::new(authorizer, client, Arc::new(tokio::sync::Mutex::new(())));
        router.set_enabled(true);
        let f = Self {
            machine,
            dir,
            router,
            cloud,
            sessions,
            wire: Arc::new(Wire {
                agent: false,
                active: Arc::new(AtomicBool::new(true)),
            }),
        };
        f.open("chat-one").await;
        f
    }
    fn call(&self, session: &str, method: &str, params: Value) -> PluginCall {
        let mut params = params;
        params["environment"] = json!(SERVER);
        if params.get("viewGeneration").is_none() {
            params["viewGeneration"] = json!(1);
        }
        PluginCall {
            r#type: PluginCall::TYPE.into(),
            plugin_id: PLUGIN_ID.into(),
            contribution_id: "cadre.gear-zero-assets.editor".into(),
            instance_id: Some("generation".into()),
            request_id: Some("rpc".into()),
            method: method.into(),
            context: PluginContextRef {
                machine_id: self.machine.clone(),
                session_id: Some(session.into()),
                workspace_path: Some("/forged-root-is-not-authority".into()),
            },
            params: Some(params),
        }
    }
    async fn invoke(&self, session: &str, method: &str, params: Value) -> Result<Value> {
        let call = self.call(session, method, params);
        self.router
            .answer_with_phase(
                &call,
                self.wire.as_ref(),
                self.router.generation(),
                Arc::new(Mutex::new(ImportPhase::default())),
            )
            .await
    }
    async fn open(&self, session: &str) {
        self.invoke(session, "view.open", json!({})).await.unwrap();
    }
    async fn grant(&self, limit: u64) {
        let q = self
            .invoke("chat-one", generations::GRANT_QUOTE, json!({"limit":limit}))
            .await
            .unwrap();
        self.invoke(
            "chat-one",
            generations::GRANT_CONFIRM,
            json!({"token":q["token"]}),
        )
        .await
        .unwrap();
    }
    async fn submit(&self, id: &str) -> Result<Value> {
        self.invoke(
            "chat-one",
            "generation.submit",
            json!({"requestId":id,"prompt":"a forest sprite","expectedCoinCost":10}),
        )
        .await
    }
    async fn state(&self) -> Value {
        self.invoke("chat-one", "generation.allowance", json!({}))
            .await
            .unwrap()
    }
}
#[tokio::test]
async fn no_grant_and_spoofed_params_cannot_submit() {
    let f = Fixture::new().await;
    let s = f.state().await;
    assert_eq!(s["allowance"]["remaining"], 0);
    assert_eq!(
        f.submit("request_00000001").await.unwrap_err().code,
        "ALLOWANCE_REQUIRED"
    );
    assert!(f.cloud.posts.lock().unwrap().is_empty());
    let mut call = f.call(
        "chat-one",
        generations::GRANT_QUOTE,
        json!({"limit":200,"sessionId":"chat-two"}),
    );
    call.context.session_id = None;
    call.context.workspace_path = Some(f.dir.path().to_str().unwrap().into());
    let mut open = call.clone();
    open.method = "view.open".into();
    let view = f
        .router
        .answer_with_phase(
            &open,
            f.wire.as_ref(),
            f.router.generation(),
            Arc::new(Mutex::new(ImportPhase::default())),
        )
        .await
        .unwrap();
    call.params.as_mut().unwrap()["viewGeneration"] = view["viewGeneration"].clone();
    assert_eq!(
        f.router
            .answer_with_phase(
                &call,
                f.wire.as_ref(),
                f.router.generation(),
                Arc::new(Mutex::new(ImportPhase::default()))
            )
            .await
            .unwrap_err()
            .code,
        "SESSION_REQUIRED"
    );
}
#[tokio::test]
async fn native_quote_is_single_use_and_bound_to_chat_revision_and_credential() {
    let f = Fixture::new().await;
    let q = f
        .invoke("chat-one", generations::GRANT_QUOTE, json!({"limit":20}))
        .await
        .unwrap();
    f.open("chat-two").await;
    assert_eq!(
        f.invoke(
            "chat-two",
            generations::GRANT_CONFIRM,
            json!({"token":q["token"],"viewGeneration":2})
        )
        .await
        .unwrap_err()
        .code,
        "QUOTE_EXPIRED"
    );
    f.grant(20).await;
    f.submit("request_00000001").await.unwrap();
    f.router
        .0
        .client
        .put_secret(SERVER, "token", Some("gzdesktop_two".into()))
        .unwrap();
    assert_eq!(
        f.submit("request_00000002").await.unwrap_err().code,
        "ALLOWANCE_REQUIRED"
    );
    assert_eq!(f.state().await["allowance"]["spent"], 10);
    f.grant(20).await;
    assert_eq!(f.state().await["allowance"]["remaining"], 10);
}
#[tokio::test]
async fn exact_price_once_receipt_restart_and_known_refund() {
    let f = Fixture::new().await;
    f.grant(20).await;
    let result = f.submit("request_00000001").await.unwrap();
    assert_eq!(result["request"]["phase"], "accepted");
    let posts = f.cloud.posts.lock().unwrap().clone();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0]["expectedCoinCost"], 10);
    assert_eq!(posts[0]["parameters"], json!({}));
    f.submit("request_00000001").await.unwrap();
    assert_eq!(f.cloud.posts.lock().unwrap().len(), 1);
    let journal = crate::gear_zero_allowance::Journal::new(&f.router.0.client.state_dir);
    let s = crate::gear_zero_allowance::Scope {
        build: None,
        message: None,
        automatic: None,
        server: SERVER.into(),
        account: "account-one".into(),
        session: "chat-one".into(),
        root: f
            .dir
            .path()
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .into(),
    };
    assert_eq!(journal.view(&s).unwrap().spent, 10);
    let polled = f
        .invoke(
            "chat-one",
            "generation.job",
            json!({"requestId":"request_00000001"}),
        )
        .await
        .unwrap();
    assert_eq!(polled["request"]["assetId"], "genasset_output");
    f.cloud.refund.store(true, Ordering::SeqCst);
    f.cloud.denied.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        f.invoke(
            "chat-one",
            "generation.job",
            json!({"requestId":"request_00000001"}),
        )
        .await
        .unwrap();
    }
    assert_eq!(f.state().await["allowance"]["remaining"], 20);
    assert_eq!(f.cloud.posts.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn lost_post_reply_retains_hold_and_is_never_resubmitted() {
    let f = Fixture::new().await;
    f.grant(20).await;
    f.cloud.fail_post.store(true, Ordering::SeqCst);
    assert_eq!(
        f.submit("request_00000001").await.unwrap_err().code,
        "GENERATION_UNCERTAIN"
    );
    assert_eq!(f.state().await["allowance"]["held"], 10);
    f.submit("request_00000001").await.unwrap();
    f.invoke(
        "chat-one",
        "generation.revoke",
        json!({"accountId":"account-one"}),
    )
    .await
    .unwrap();
    f.grant(20).await;
    assert_eq!(f.state().await["allowance"]["remaining"], 10);
    assert_eq!(f.cloud.posts.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn price_change_is_refused_before_post_and_unicode_prompt_bound_is_real() {
    let f = Fixture::new().await;
    f.grant(20).await;
    f.cloud.price.store(11, Ordering::SeqCst);
    assert_eq!(
        f.submit("request_00000001").await.unwrap_err().code,
        "PRICE_CHANGED"
    );
    assert!(f.cloud.posts.lock().unwrap().is_empty());
    f.cloud.price.store(10, Ordering::SeqCst);
    f.invoke(
        "chat-one",
        "generation.submit",
        json!({"requestId":"request_00000002","prompt":"森".repeat(4000),"expectedCoinCost":10}),
    )
    .await
    .unwrap();
    assert_eq!(
        f.cloud.posts.lock().unwrap()[0]["prompt"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        4000
    );
}
#[tokio::test]
async fn revoke_or_native_workspace_change_while_awaiting_wallet_prevents_admission() {
    for change in ["revoke", "workspace"] {
        let f = Arc::new(Fixture::new().await);
        f.grant(20).await;
        f.cloud.pause_wallet.store(true, Ordering::SeqCst);
        let task = {
            let f = f.clone();
            tokio::spawn(async move { f.submit("request_00000001").await })
        };
        f.cloud.entered.notified().await;
        if change == "revoke" {
            f.invoke(
                "chat-one",
                "generation.revoke",
                json!({"accountId":"account-one"}),
            )
            .await
            .unwrap();
        } else {
            f.sessions.0.lock().unwrap().remove("chat-one");
        }
        f.cloud.release.notify_one();
        assert!(task.await.unwrap().is_err());
        assert!(f.cloud.posts.lock().unwrap().is_empty());
    }
}
#[tokio::test]
async fn ended_agent_registration_cannot_admit_after_native_wallet_wait() {
    let f = Arc::new(Fixture::new().await);
    f.grant(20).await;
    let active = Arc::new(AtomicBool::new(true));
    let wire = Arc::new(Wire {
        agent: true,
        active: active.clone(),
    });
    f.cloud.pause_wallet.store(true, Ordering::SeqCst);
    let task = {
        let f = f.clone();
        tokio::spawn(async move {
            let mut call = f.call(
                "chat-one",
                "generation.submit",
                json!({"requestId":"request_00000001","prompt":"sprite","expectedCoinCost":10}),
            );
            call.contribution_id = "cadre.gear-zero-assets.service".into();
            f.router
                .answer_with_phase(
                    &call,
                    wire.as_ref(),
                    f.router.generation(),
                    Arc::new(Mutex::new(ImportPhase::default())),
                )
                .await
        })
    };
    f.cloud.entered.notified().await;
    active.store(false, Ordering::SeqCst);
    f.cloud.release.notify_one();
    assert_eq!(task.await.unwrap().unwrap_err().code, "SESSION_ENDED");
    assert!(f.cloud.posts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_grant_cannot_confirm_stale_spent_or_held_disclosures() {
    let f = Fixture::new().await;
    f.grant(20).await;
    let quote = f
        .invoke("chat-one", generations::GRANT_QUOTE, json!({"limit":50}))
        .await
        .unwrap();
    f.submit("request_00000001").await.unwrap();
    assert_eq!(
        f.invoke(
            "chat-one",
            generations::GRANT_CONFIRM,
            json!({"token":quote["token"]})
        )
        .await
        .unwrap_err()
        .code,
        "ALLOWANCE_CHANGED"
    );
    assert_eq!(f.state().await["allowance"]["limit"], 20);
}

#[tokio::test]
async fn actual_manager_session_cwd_overrides_supplied_workspace_and_missing_chat_is_refused() {
    use crate::asset_studio::SessionWorkspaces;
    use cadre_protocol::generated::{SessionStatus, Vendor};
    let root = tempfile::tempdir().unwrap();
    let expected =
        cadre_fs::paths::strip_verbatim(&root.path().canonicalize().unwrap().to_string_lossy());
    let registry = Arc::new(crate::adapters::create_adapter_registry());
    let manager = cadre_daemon::SessionManager::new(cadre_daemon::Deps::new(registry));
    manager.register_deferred_mirror(
        "native-chat",
        "local",
        Vendor::Claude,
        &expected,
        Arc::new(|_| Box::pin(async { panic!("Attribution must not launch a vendor process") })),
        None,
        None,
        None,
        None,
        None,
        SessionStatus::Ended,
    );
    let sessions = crate::asset_studio::ManagerSessions(manager);
    assert_eq!(sessions.cwd_of("native-chat"), Some(expected.clone()));
    let registered = expected.clone();
    let fs = Arc::new(cadre_fs::FsAuthorizer::new(
        cadre_fs::FsRootSources::new()
            .projects(move || vec![cadre_fs::RootSource::new("project", registered.clone())])
            .build(),
        Arc::new(|_| Some(Role::Owner)),
    ));
    let auth = StudioAuthorizer::new(Arc::new(sessions), fs);
    let ctx = PluginContextRef {
        machine_id: "local".into(),
        session_id: Some("native-chat".into()),
        workspace_path: Some("/forged".into()),
    };
    let wire = Wire {
        agent: false,
        active: Arc::new(AtomicBool::new(true)),
    };
    let resolved = auth
        .resolve_context(&ctx, &requester_of(&wire), FsAccess::Write)
        .await
        .unwrap();
    assert_eq!(
        Path::new(&resolved.root).canonicalize().unwrap(),
        root.path().canonicalize().unwrap()
    );
    auth.check_session_root("native-chat", &requester_of(&wire), &expected)
        .unwrap();
    assert!(auth
        .check_session_root("missing-chat", &requester_of(&wire), &expected)
        .is_err());
}

#[tokio::test]
async fn all_supported_media_routes_keep_native_prices_sources_and_actual_jobs() {
    for operation in operations::OPERATIONS {
        let f = Fixture::new().await;
        f.grant(20).await;
        let mut params = json!({"requestId":"request_operations_01","operation":operation,"prompt":"test words","parameters":{"duration":3},"expectedCoinCost":10});
        if [
            "gemini.edit",
            "tripo.image",
            "seedance.image",
            "elevenlabs.isolate",
            "elevenlabs.voice-change",
        ]
        .contains(operation)
        {
            params["inputAssetId"] = json!("genasset_input");
        }
        if operation.starts_with("tripo.")
            && !matches!(
                *operation,
                "tripo.text" | "tripo.image" | "tripo.character" | "tripo.multiview"
            )
        {
            params["sourceAssetId"] = json!("genasset_model");
        }
        if *operation == "tripo.multiview" {
            params["references"] = json!([{"view":"front","inputAssetId":"genasset_front"},{"view":"back","inputAssetId":"genasset_back"}]);
        }
        let result = f
            .invoke("chat-one", "generation.submit", params)
            .await
            .unwrap();
        assert_eq!(result["request"]["jobId"], "genjob_request_operations_01");
        let posts = f.cloud.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["operation"], *operation);
        assert_eq!(posts[0]["parameters"]["duration"], 3);
        assert_eq!(posts[0]["expectedCoinCost"], 10);
    }
}
#[tokio::test]
async fn local_input_upload_is_fingerprinted_and_failed_upload_never_spends_generation() {
    let f = Fixture::new().await;
    f.grant(20).await;
    std::fs::write(f.dir.path().join("source.png"), b"reviewed image bytes").unwrap();
    let mut params = json!({"requestId":"request_local_input01","operation":"tripo.image","prompt":"model","inputPath":"source.png","expectedInputSha256":digest(b"reviewed image bytes"),"expectedCoinCost":10});
    let mut changed = params.clone();
    changed["expectedInputSha256"] = json!("0".repeat(64));
    assert!(f
        .invoke("chat-one", "generation.submit", changed)
        .await
        .is_err());
    assert!(f.cloud.uploads.lock().unwrap().is_empty());
    f.cloud.fail_upload.store(true, Ordering::SeqCst);
    assert!(f
        .invoke("chat-one", "generation.submit", params.clone())
        .await
        .is_err());
    assert!(f.cloud.posts.lock().unwrap().is_empty());
    assert_eq!(f.state().await["allowance"]["remaining"], 20);
    f.cloud.fail_upload.store(false, Ordering::SeqCst);
    params["requestId"] = json!("request_local_input02");
    let answer = f
        .invoke("chat-one", "generation.submit", params)
        .await
        .unwrap();
    assert_eq!(answer["request"]["status"], "queued");
    let posts = f.cloud.posts.lock().unwrap();
    assert_eq!(posts[0]["inputId"], "geninput_2");
    assert!(posts[0].get("inputPath").is_none());
    assert!(posts[0].get("expectedInputSha256").is_none());
}
#[tokio::test]
async fn multiview_uploads_pin_each_side_and_invalid_options_never_dispatch() {
    let f = Fixture::new().await;
    f.grant(20).await;
    std::fs::write(f.dir.path().join("front.png"), b"front").unwrap();
    std::fs::write(f.dir.path().join("back.png"), b"back").unwrap();
    let params = json!({"requestId":"request_multiview001","operation":"tripo.multiview","parameters":{},"references":[{"view":"front","inputPath":"front.png","expectedInputSha256":digest(b"front")},{"view":"back","inputPath":"back.png","expectedInputSha256":digest(b"back")}],"expectedCoinCost":10});
    f.invoke("chat-one", "generation.submit", params)
        .await
        .unwrap();
    assert_eq!(f.cloud.uploads.lock().unwrap().len(), 2);
    assert_eq!(
        f.cloud.posts.lock().unwrap()[0]["references"],
        json!([{"view":"front","inputId":"geninput_1"},{"view":"back","inputId":"geninput_2"}])
    );
    let bad = json!({"requestId":"request_bad_option001","operation":"seedance.text","prompt":"video","parameters":{"unadvertised":true},"expectedCoinCost":10});
    assert!(f
        .invoke("chat-one", "generation.submit", bad)
        .await
        .is_err());
    assert_eq!(f.cloud.posts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn reviewed_account_and_bounded_descriptors_fail_before_generation() {
    let f = Fixture::new().await;
    f.grant(20).await;
    let refused = f.invoke("chat-one", "generation.submit", json!({"requestId":"request_wrong_account","operation":"tripo.text","prompt":"test","expectedCoinCost":10,"expectedAccountId":"account-other"})).await.unwrap_err();
    assert_eq!(refused.code, "ACCOUNT_CHANGED");
    assert!(f.cloud.posts.lock().unwrap().is_empty());
    f.cloud.oversized_capabilities.store(true, Ordering::SeqCst);
    let refused = f
        .invoke("chat-one", "generation.operations", json!({}))
        .await
        .unwrap_err();
    assert_eq!(refused.code, "SERVER_RESPONSE");
}

#[cfg(any(unix, windows))]
#[allow(dead_code)]
struct BuildAgent<'a>(&'a str);
#[cfg(any(unix, windows))]
impl ReplyContext for BuildAgent<'_> {
    fn connection_id(&self) -> &str {
        "local-generation-build-agent"
    }
    fn identity(&self) -> Option<&cadre_fs::CallerIdentity> {
        Some(&OWNER)
    }
    fn agent_session(&self) -> Option<&str> {
        Some(self.0)
    }
    fn reply(&self, _: DaemonEvent) {}
}
#[cfg(any(unix, windows))]
#[allow(dead_code)]
impl Fixture {
    async fn build_agent(&self, session: &str, method: &str, params: Value) -> Result<Value> {
        let mut call = self.call(session, method, params);
        call.contribution_id = "cadre.gear-zero-assets.service".into();
        self.router
            .answer_with_phase(
                &call,
                &BuildAgent(session),
                self.router.generation(),
                Arc::new(Mutex::new(ImportPhase::default())),
            )
            .await
    }
    async fn grant_build(&self, id: uuid::Uuid, limit: u64) -> Result<Value> {
        let quote = self
            .invoke(
                "chat-one",
                generations::GRANT_QUOTE,
                json!({"buildId":id,"limit":limit}),
            )
            .await?;
        assert_eq!(quote["build"]["id"], id.to_string());
        assert_eq!(quote["sessionId"], format!("build:{id}"));
        self.invoke(
            "chat-one",
            generations::GRANT_CONFIRM,
            json!({"buildId":id,"token":quote["token"]}),
        )
        .await
    }
}

#[path = "gear_zero_auto_runtime_tests.rs"]
mod automatic;
