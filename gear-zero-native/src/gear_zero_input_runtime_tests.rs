//! Real SessionManager + scripted vendor + fake billing, including actual host submission.
use super::*;
use crate::gear_zero_assets::input_routes;
use crate::gear_zero_input::{Controller, Selection};
use cadre_daemon::input_provenance::InputObserver;
use cadre_daemon::testing::{seq_ids, FakeAdapter, FakeAdapterOptions};
use cadre_daemon::{AdapterRegistry, Deps, SessionManager};
use cadre_protocol::generated::{ClientCommand, EventKind};

struct Native {
    f: Fixture,
    inputs: Arc<Controller>,
    manager: SessionManager,
    adapter: Arc<FakeAdapter>,
    events: Arc<Mutex<Vec<DaemonEvent>>>,
    _subscription: Box<dyn Fn() + Send + Sync>,
}
impl Native {
    async fn new(options: FakeAdapterOptions) -> Self {
        let mut f = Fixture::new().await;
        let inputs = Controller::new(&f.router.0.client.state_dir);
        let adapter = FakeAdapter::new(FakeAdapterOptions {
            id: "message-native".into(),
            keep_open: true,
            ..options
        });
        let mut registry = AdapterRegistry::new();
        registry.register(adapter.clone());
        let mut deps = Deps::new(Arc::new(registry));
        deps.input_observer = Some(inputs.clone());
        deps.new_id = seq_ids(&["chat-one"]);
        deps.vendor_home = f.dir.path().join("empty-vendor-home");
        let manager = SessionManager::new(deps);
        manager.set_machine_owner("owner");
        let events = Arc::new(Mutex::new(Vec::new()));
        let out = events.clone();
        let subscription = manager.on_event(move |event| out.lock().unwrap().push(event));
        let root = f.sessions.0.lock().unwrap()["chat-one"].clone();
        let command:ClientCommand=serde_json::from_value(json!({"type":"session.spawn","machineId":"local","vendor":"claude","cwd":root,"args":{"adapterId":"message-native"}})).unwrap();
        let ctx = cadre_daemon::ReplyContext {
            connection_id: "local-generation-test".into(),
            identity: Some(cadre_protocol::generated::Viewer {
                user_id: "owner".into(),
                name: "Owner".into(),
                avatar: None,
            }),
            ..cadre_daemon::ReplyContext::direct()
        };
        manager.handle(command, &ctx).await;
        assert!(
            manager.native_input_binding("chat-one").is_some(),
            "the scripted native session must be live"
        );
        // Match production: authorization reads the real manager, not the helper's
        // independent session map. This exercises manager -> input-fence ordering.
        let projects = f
            .sessions
            .0
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let fs = Arc::new(cadre_fs::FsAuthorizer::new(
            cadre_fs::FsRootSources::new()
                .projects(move || {
                    projects
                        .iter()
                        .map(|root| cadre_fs::RootSource::new("project", root.clone()))
                        .collect()
                })
                .build(),
            Arc::new(|_| Some(Role::Owner)),
        ));
        Arc::get_mut(&mut f.router.0).unwrap().authorizer = Arc::new(StudioAuthorizer::new(
            Arc::new(crate::asset_studio::ManagerSessions(manager.clone())),
            fs.clone(),
        ));
        #[cfg(any(unix, windows))]
        {
            let builds = crate::build_execution::router::Router::local(
                cadre_plugin_orchestration::asset_studio::StudioAuthorizer::new(
                    Arc::new(cadre_plugin_orchestration::asset_studio::ManagerSessions(
                        manager.clone().into(),
                    )),
                    fs,
                ),
                manager.clone(),
                f.dir.path().join("native-build-authority"),
            );
            f.router = f.router.with_builds(builds);
        }
        f.router = f.router.with_inputs(inputs.clone(), manager.clone());
        f.router.set_enabled(true);
        Self {
            f,
            inputs,
            manager,
            adapter,
            events,
            _subscription: Box::new(subscription),
        }
    }
    async fn host(&self, method: &str, params: Value) -> Result<Value> {
        self.f
            .router
            .input_answer(
                &self.f.call("chat-one", method, params),
                self.f.wire.clone(),
                self.f.router.generation(),
            )
            .await
    }
    async fn send(&self, text: &str, limit: u64, steer: bool) -> Value {
        let quote = self
            .host(
                input_routes::QUOTE,
                json!({"text":text,"limit":limit,"steer":steer}),
            )
            .await
            .unwrap();
        self.host(input_routes::CONFIRM, json!({"token":quote["token"]}))
            .await
            .unwrap()
    }
    async fn accepted(&self) -> uuid::Uuid {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Selection::Message(funding) = self.inputs.capture(Some("chat-one")) {
                    return funding.id();
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("durable native acceptance must activate the reviewed epoch")
    }
    async fn event(&self, kind: EventKind, data: Value) {
        let marker = uuid::Uuid::new_v4().to_string();
        let agent = self.adapter.last_session().unwrap();
        agent
            .queue()
            .push(cadre_daemon::NormalizedEvent::new(kind, data));
        agent.queue().push(cadre_daemon::NormalizedEvent::new(
            EventKind::Status,
            json!({"phase":"message-funding-barrier","marker":marker}),
        ));
        tokio::time::timeout(Duration::from_secs(3),async {loop {if self.events.lock().unwrap().iter().any(|event|matches!(event,DaemonEvent::SessionEvent(e) if e.event.data.as_ref().is_some_and(|data|data["marker"]==marker))) {break;}tokio::task::yield_now().await;}}).await.unwrap();
    }
    async fn ordinary(&self, text: &str) {
        let command=serde_json::from_value(json!({"type":"session.input","sessionId":"chat-one","userId":"owner","clientMsgId":uuid::Uuid::new_v4().to_string(),"text":text,"queueWhenBusy":false})).unwrap();
        self.manager
            .handle(
                command,
                &cadre_daemon::ReplyContext {
                    connection_id: "local-generation-test".into(),
                    identity: Some(cadre_protocol::generated::Viewer {
                        user_id: "owner".into(),
                        name: "Owner".into(),
                        avatar: None,
                    }),
                    ..cadre_daemon::ReplyContext::direct()
                },
            )
            .await;
    }
}
#[tokio::test]
async fn host_review_is_exact_one_use_and_only_native_acceptance_activates_coins() {
    let n = Native::new(FakeAdapterOptions::default()).await;
    let quote = n
        .host(
            input_routes::QUOTE,
            json!({"text":"draw a tree","limit":50}),
        )
        .await
        .unwrap();
    assert!(n.adapter.last_session().unwrap().sent().is_empty());
    assert_eq!(quote["text"], "draw a tree");
    assert_eq!(quote["project"], n.f.sessions.0.lock().unwrap()["chat-one"]);
    n.host(input_routes::CONFIRM, json!({"token":quote["token"]}))
        .await
        .unwrap();
    let id = n.accepted().await;
    assert_eq!(
        n.adapter.last_session().unwrap().sent(),
        vec!["draw a tree"]
    );
    assert_eq!(
        n.host(input_routes::CONFIRM, json!({"token":quote["token"]}))
            .await
            .unwrap_err()
            .code,
        "QUOTE_EXPIRED"
    );
    let result = n.f.submit("message_request_0001").await.unwrap();
    assert_eq!(result["state"]["messageId"], id.to_string());
    assert_eq!(n.f.cloud.posts.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn zero_send_and_exact_spoken_review_supersede_one_purse_without_resetting_spend() {
    let n = Native::new(FakeAdapterOptions::default()).await;
    n.send("use fifty coins to draw", 0, false).await;
    let id = n.accepted().await;
    assert_eq!(
        n.f.submit("message_request_0001").await.unwrap_err().code,
        "ALLOWANCE_REQUIRED"
    );
    assert!(n
        .host(
            input_routes::QUOTE,
            json!({"words":"USE FIFTY COINS","limit":50})
        )
        .await
        .is_err());
    let proposed =
        n.f.invoke(
            "chat-one",
            "generation.propose",
            json!({"words":"use fifty coins"}),
        )
        .await
        .unwrap();
    assert_eq!(proposed["authorized"], false);
    assert_eq!(proposed["limit"], 50);
    assert!(n.f.cloud.posts.lock().unwrap().is_empty());
    let q = n
        .host(
            input_routes::QUOTE,
            json!({"words":"use fifty coins","limit":50}),
        )
        .await
        .unwrap();
    n.host(input_routes::CONFIRM, json!({"token":q["token"]}))
        .await
        .unwrap();
    n.f.submit("message_request_0001").await.unwrap();
    let q = n
        .host(
            input_routes::QUOTE,
            json!({"words":"fifty coins","limit":60}),
        )
        .await
        .unwrap();
    assert_eq!(q["spent"], 10);
    n.host(input_routes::CONFIRM, json!({"token":q["token"]}))
        .await
        .unwrap();
    let state = n.f.state().await;
    assert_eq!(state["messageId"], id.to_string());
    assert_eq!(state["allowance"]["spent"], 10);
    assert_eq!(state["allowance"]["remaining"], 50);
}
#[tokio::test]
async fn ordinary_new_input_pauses_message_funding_without_a_standing_chat_fallback() {
    let n = Native::new(FakeAdapterOptions::default()).await;
    n.f.grant(200).await;
    n.send("message budget", 20, false).await;
    n.accepted().await;
    n.ordinary("unreviewed input with owner attribution").await;
    assert_eq!(
        n.f.submit("message_request_0001").await.unwrap_err().code,
        "MESSAGE_ALLOWANCE_UNAVAILABLE"
    );
    assert!(n.f.cloud.posts.lock().unwrap().is_empty());
    n.f.grant(30).await; // A fresh owner financial gesture is the only standing-mode switch.
    n.f.submit("message_request_0002").await.unwrap();
}
#[tokio::test]
async fn rejected_adapter_send_retains_uncertainty_without_a_drawable_purse() {
    let n = Native::new(FakeAdapterOptions {
        send_error: Some("provider reply lost".into()),
        ..FakeAdapterOptions::default()
    })
    .await;
    n.send("may or may not have reached the provider", 50, false)
        .await;
    assert!(matches!(
        n.inputs.capture(Some("chat-one")),
        Selection::Unavailable
    ));
    assert_eq!(n.inputs.state("chat-one")["pendingDeliveries"], 1);
    assert!(n.f.submit("message_request_0001").await.is_err());
    assert!(n.f.cloud.posts.lock().unwrap().is_empty());
}
#[tokio::test]
async fn pending_steer_is_not_accepted_until_the_native_provider_consumes_it() {
    let n = Native::new(FakeAdapterOptions {
        can_steer: true,
        ..FakeAdapterOptions::default()
    })
    .await;
    n.event(EventKind::AssistantText, json!({"text":"working"}))
        .await;
    n.send("use fifty coins", 50, true).await;
    assert!(matches!(
        n.inputs.capture(Some("chat-one")),
        Selection::Unavailable
    ));
    let queued = n
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| {
            if let DaemonEvent::QueueState(q) = event {
                Some(q.entries.clone())
            } else {
                None
            }
        })
        .next_back()
        .unwrap();
    n.event(EventKind::Status,json!({"phase":cadre_protocol::lifecycle::STEER_DELIVERED_PHASE,cadre_protocol::lifecycle::STEER_ID_KEY:queued[0].id})).await;
    n.accepted().await;
    n.f.submit("message_request_0001").await.unwrap();
}
#[tokio::test]
async fn input_during_price_read_cannot_retarget_or_dispatch_the_old_invocation() {
    let n = Arc::new(Native::new(FakeAdapterOptions::default()).await);
    n.send("old accepted message", 50, false).await;
    n.accepted().await;
    n.f.cloud.pause_wallet.store(true, Ordering::SeqCst);
    let worker = n.clone();
    let submit = tokio::spawn(async move { worker.f.submit("message_request_0001").await });
    n.f.cloud.entered.notified().await;
    n.ordinary("new unreviewed words").await;
    n.f.cloud.release.notify_one();
    assert_eq!(
        submit.await.unwrap().unwrap_err().code,
        "MESSAGE_ALLOWANCE_UNAVAILABLE"
    );
    assert!(n.f.cloud.posts.lock().unwrap().is_empty());
}
#[tokio::test]
async fn newer_message_refund_restores_only_the_original_retained_purse() {
    let n = Native::new(FakeAdapterOptions::default()).await;
    n.send("original", 50, false).await;
    let old = n.accepted().await;
    n.f.submit("message_request_0001").await.unwrap();
    n.ordinary("invalidate old").await;
    n.send("new reviewed message", 20, false).await;
    n.event(EventKind::Status, json!({"phase":"result"})).await;
    cadre_daemon::testing::flush_queue_now(&n.manager, "chat-one").await;
    let new = n.accepted().await;
    assert_ne!(old, new);
    n.f.cloud.refund.store(true, Ordering::SeqCst);
    let result =
        n.f.invoke(
            "chat-one",
            "generation.job",
            json!({"requestId":"message_request_0001","messageId":old}),
        )
        .await
        .unwrap();
    assert_eq!(result["request"]["phase"], "refunded");
    let state = n.f.state().await;
    assert_eq!(state["messageId"], new.to_string());
    assert_eq!(state["allowance"]["remaining"], 20);
    assert_eq!(state["allowance"]["spent"], 0);
}

#[tokio::test]
async fn owner_can_revoke_retained_message_funds_after_logout_and_native_invalidation() {
    let n = Native::new(FakeAdapterOptions::default()).await;
    n.send("retained funds", 50, false).await;
    let id = n.accepted().await;
    let receipt = n.inputs.receipt(id).unwrap();
    n.inputs
        .invalidate(&n.manager.native_input_binding("chat-one").unwrap());
    n.f.router
        .0
        .client
        .put_secret(SERVER, "token", None)
        .unwrap();
    n.host(input_routes::REVOKE, json!({"receiptId":id}))
        .await
        .unwrap();
    assert!(!n.inputs.journal.view(&receipt.scope).unwrap().active);
    assert!(n.f.cloud.posts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn real_native_agent_without_viewer_identity_can_read_its_original_message_job() {
    struct NativeAgent;
    impl ReplyContext for NativeAgent {
        fn connection_id(&self) -> &str {
            "local-generation-test"
        }
        fn agent_session(&self) -> Option<&str> {
            Some("chat-one")
        }
        fn reply(&self, _: DaemonEvent) {}
    }
    let n = Native::new(FakeAdapterOptions::default()).await;
    n.send("native agent generation", 50, false).await;
    let id = n.accepted().await;
    let call = n.f.call("chat-one", "generation.submit", json!({"requestId":"agent_message_0001","operation":"gemini.generate","prompt":"forest","expectedCoinCost":10}));
    let generated =
        n.f.router
            .answer_with_phase(
                &call,
                &NativeAgent,
                n.f.router.generation(),
                Arc::new(Mutex::new(ImportPhase::default())),
            )
            .await
            .unwrap();
    assert_eq!(generated["state"]["messageId"], id.to_string());
    n.ordinary("new native input").await;
    let job = n.f.call(
        "chat-one",
        "generation.job",
        json!({"requestId":"agent_message_0001","messageId":id}),
    );
    let retained =
        n.f.router
            .answer_with_phase(
                &job,
                &NativeAgent,
                n.f.router.generation(),
                Arc::new(Mutex::new(ImportPhase::default())),
            )
            .await
            .unwrap();
    assert_eq!(retained["state"]["messageId"], id.to_string());
    assert_eq!(n.f.cloud.posts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn reenable_cannot_activate_the_pre_disable_pending_default() {
    let n = Native::new(FakeAdapterOptions {
        can_steer: true,
        ..FakeAdapterOptions::default()
    })
    .await;
    n.event(EventKind::AssistantText, json!({"text":"working"}))
        .await;
    let sent = n.send("pre-disable reviewed words", 50, true).await;
    let id = uuid::Uuid::parse_str(sent["receiptId"].as_str().unwrap()).unwrap();
    let queued = n
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| {
            if let DaemonEvent::QueueState(q) = event {
                Some(q.entries.clone())
            } else {
                None
            }
        })
        .next_back()
        .unwrap();
    n.f.router.set_enabled(false);
    n.f.router.set_enabled(true);
    n.event(EventKind::Status, json!({"phase":cadre_protocol::lifecycle::STEER_DELIVERED_PHASE,cadre_protocol::lifecycle::STEER_ID_KEY:queued[0].id})).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if n.inputs.review("chat-one", "reviewed words").is_ok() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        n.inputs.capture(Some("chat-one")),
        Selection::Unavailable
    ));
    assert_eq!(
        n.inputs
            .journal
            .view(&n.inputs.receipt(id).unwrap().scope)
            .unwrap()
            .limit,
        0
    );
    assert!(n.f.cloud.posts.lock().unwrap().is_empty());
    // A new explicit owner review can authorize the retained accepted words.
    let quote = n
        .host(
            input_routes::QUOTE,
            json!({"words":"reviewed words","limit":20}),
        )
        .await
        .unwrap();
    n.host(input_routes::CONFIRM, json!({"token":quote["token"]}))
        .await
        .unwrap();
    assert!(matches!(
        n.inputs.capture(Some("chat-one")),
        Selection::Message(_)
    ));
}

#[tokio::test]
async fn standing_invocation_captured_before_auth_wait_cannot_spend_after_message_send() {
    let n = Arc::new(Native::new(FakeAdapterOptions::default()).await);
    n.f.grant(100).await;
    let quote = n
        .host(
            input_routes::QUOTE,
            json!({"text":"a zero-funded new message","limit":0}),
        )
        .await
        .unwrap();
    n.f.cloud.pause_wallet.store(true, Ordering::SeqCst);
    let sender = n.clone();
    let confirming = tokio::spawn(async move {
        sender
            .host(input_routes::CONFIRM, json!({"token":quote["token"]}))
            .await
    });
    n.f.cloud.entered.notified().await;
    let mut submit = Box::pin(n.f.submit("stale_standing_0001"));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(submit.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    n.f.cloud.release.notify_one();
    confirming.await.unwrap().unwrap();
    n.accepted().await;
    assert_eq!(
        submit.await.unwrap_err().code,
        "MESSAGE_ALLOWANCE_UNAVAILABLE"
    );
    assert!(n.f.cloud.posts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fresh_standing_grant_disables_old_spoken_review() {
    let n = Native::new(FakeAdapterOptions::default()).await;
    n.send("use fifty coins", 0, false).await;
    n.accepted().await;
    n.f.grant(20).await;
    assert!(n
        .host(
            input_routes::QUOTE,
            json!({"words":"use fifty coins","limit":50})
        )
        .await
        .is_err());
    assert!(n.f.cloud.posts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn revoking_pending_native_steer_survives_actual_consumption() {
    pending_revoke(false).await;
}
#[tokio::test]
async fn generation_revoke_of_pending_steer_survives_actual_consumption() {
    pending_revoke(true).await;
}
async fn pending_revoke(generation_route: bool) {
    let n = Native::new(FakeAdapterOptions {
        can_steer: true,
        ..FakeAdapterOptions::default()
    })
    .await;
    n.event(EventKind::AssistantText, json!({"text":"working"}))
        .await;
    let result = n.send("use fifty coins", 50, true).await;
    let id = uuid::Uuid::parse_str(result["receiptId"].as_str().unwrap()).unwrap();
    if generation_route {
        n.f.invoke(
            "chat-one",
            "generation.revoke",
            json!({"messageId":id,"accountId":"account-one"}),
        )
        .await
        .unwrap();
    } else {
        n.host(input_routes::REVOKE, json!({"receiptId":id}))
            .await
            .unwrap();
    }
    let queued = n
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| {
            if let DaemonEvent::QueueState(q) = event {
                Some(q.entries.clone())
            } else {
                None
            }
        })
        .next_back()
        .unwrap();
    n.event(EventKind::Status, json!({"phase":cadre_protocol::lifecycle::STEER_DELIVERED_PHASE,cadre_protocol::lifecycle::STEER_ID_KEY:queued[0].id})).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if n.host(input_routes::STATUS, json!({})).await.unwrap()["receipt"]["id"]
                == id.to_string()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(n.f.submit("revoked_pending_0001").await.is_err());
    let scope = n.inputs.receipt(id).unwrap().scope;
    assert_eq!(n.inputs.journal.view(&scope).unwrap().limit, 0);
    let q = n
        .host(
            input_routes::QUOTE,
            json!({"words":"use fifty coins","limit":50}),
        )
        .await
        .unwrap();
    n.host(input_routes::CONFIRM, json!({"token":q["token"]}))
        .await
        .unwrap();
    n.f.submit("reviewed_pending_0001").await.unwrap();
    assert_eq!(n.f.cloud.posts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn automatic_settings_explicitly_overrides_zero_message_budget_without_rewriting_it() {
    let n = Native::new(FakeAdapterOptions::default()).await;
    let quote = n
        .host(
            input_routes::QUOTE,
            json!({"text":"a zero funded native message","limit":0}),
        )
        .await
        .unwrap();
    n.host(input_routes::CONFIRM, json!({"token":quote["token"]}))
        .await
        .unwrap();
    n.accepted().await;
    let message = n.host(input_routes::STATUS, json!({})).await.unwrap();
    let receipt = message["receipt"]["id"].clone();
    assert!(n.f.submit("automatic_message_off1").await.is_err());
    let policy = super::automatic::enable(&n.f).await;
    n.f.invoke(
        "chat-one",
        "generation.capabilities",
        json!({"operation":"tripo.text"}),
    )
    .await
    .unwrap();
    n.f.invoke("chat-one", "generation.operations", json!({}))
        .await
        .unwrap();
    let paid = n.f.submit("automatic_message_on01").await.unwrap();
    assert_eq!(paid["state"]["allowance"]["unlimited"], true);
    assert!(paid["state"]["messageId"].is_null());
    super::automatic::host(
        &n.f,
        crate::gear_zero_assets::auto_routes::DISABLE,
        json!({"id":policy["id"]}),
    )
    .await
    .unwrap();
    assert!(n.f.submit("automatic_message_off2").await.is_err());
    let original = n.host(input_routes::STATUS, json!({})).await.unwrap();
    assert_eq!(original["receipt"]["id"], receipt);
    assert_eq!(original["allowance"]["limit"], 0);
    assert_eq!(original["allowance"]["spent"], 0);
}

#[tokio::test]
async fn automatic_companion_bounds_host_message_aggregate_responses_at_journal_capacity() {
    let n = Native::new(FakeAdapterOptions::default()).await;
    let text = format!("use fifty coins {}", "x".repeat(31_900));
    let quote = n
        .host(input_routes::QUOTE, json!({"text":text,"limit":50}))
        .await
        .unwrap();
    n.host(input_routes::CONFIRM, json!({"token":quote["token"]}))
        .await
        .unwrap();
    n.accepted().await;
    n.f.submit("message_history_seed1").await.unwrap();
    let path =
        n.f.router
            .0
            .client
            .state_dir
            .join("gear-zero-generation/journal.json");
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let original = stored["requests"][0].clone();
    stored["requests"] = json!((0..512)
        .map(|index| {
            let mut row = original.clone();
            row["requestId"] = json!(format!("message_full_{index:05}"));
            row["jobId"] = json!(format!("genjob_message_{index:05}"));
            row["cost"] = json!(0);
            row
        })
        .collect::<Vec<_>>());
    std::fs::write(path, serde_json::to_vec(&stored).unwrap()).unwrap();
    let status = n.host(input_routes::STATUS, json!({})).await.unwrap();
    assert_eq!(status["allowance"]["requests"].as_array().unwrap().len(), 0);
    assert!(serde_json::to_vec(&status).unwrap().len() < 64 * 1024);
    let grant = n
        .host(
            input_routes::QUOTE,
            json!({"words":"fifty coins","limit":50}),
        )
        .await
        .unwrap();
    let confirmed = n
        .host(input_routes::CONFIRM, json!({"token":grant["token"]}))
        .await
        .unwrap();
    assert_eq!(
        confirmed["allowance"]["requests"].as_array().unwrap().len(),
        0
    );
    assert!(serde_json::to_vec(&confirmed).unwrap().len() < 64 * 1024);
}

#[tokio::test]
async fn automatic_quotes_and_operations_work_while_message_funding_is_revoked_and_paused() {
    let n = Native::new(FakeAdapterOptions::default()).await;
    let quote = n
        .host(
            input_routes::QUOTE,
            json!({"text":"a paused native message","limit":0}),
        )
        .await
        .unwrap();
    n.host(input_routes::CONFIRM, json!({"token":quote["token"]}))
        .await
        .unwrap();
    let id = n.accepted().await;
    n.host(input_routes::REVOKE, json!({"receiptId":id}))
        .await
        .unwrap();
    assert_eq!(
        n.f.invoke(
            "chat-one",
            "generation.capabilities",
            json!({"operation":"tripo.text"})
        )
        .await
        .unwrap_err()
        .code,
        "MESSAGE_ALLOWANCE_UNAVAILABLE"
    );
    super::automatic::enable(&n.f).await;
    n.f.invoke(
        "chat-one",
        "generation.capabilities",
        json!({"operation":"tripo.text"}),
    )
    .await
    .unwrap();
    n.f.invoke("chat-one", "generation.operations", json!({}))
        .await
        .unwrap();
    n.f.submit("automatic_paused_paid1").await.unwrap();
    assert_eq!(n.f.cloud.posts.lock().unwrap().len(), 1);
}
