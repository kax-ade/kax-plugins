use super::*;
use crate::gear_zero_assets::auto_routes;
fn media(id: &str, operation: &str) -> Value {
    json!({"requestId":id,"operation":operation,"prompt":"test media","parameters":{"duration":3},"expectedCoinCost":10})
}
pub(super) async fn host(f: &Fixture, method: &str, params: Value) -> Result<Value> {
    let call = f.call("chat-one", method, params);
    f.router
        .automatic_answer(&call, f.wire.clone(), f.router.generation())
        .await
}
pub(super) async fn enable(f: &Fixture) -> Value {
    let quote = host(f, auto_routes::QUOTE, json!({})).await.unwrap();
    host(f, auto_routes::CONFIRM, json!({"token":quote["token"]}))
        .await
        .unwrap()
}
#[tokio::test]
async fn automatic_owner_quote_is_one_use_and_model_cannot_enable() {
    let f = Fixture::new().await;
    let q = host(&f, auto_routes::QUOTE, json!({})).await.unwrap();
    assert_eq!(q["accountId"], "account-one");
    let call = f.call(
        "chat-one",
        auto_routes::CONFIRM,
        json!({"token":q["token"]}),
    );
    let agent = Arc::new(Wire {
        agent: true,
        active: Arc::new(AtomicBool::new(true)),
    });
    assert_eq!(
        f.router
            .automatic_answer(&call, agent, f.router.generation())
            .await
            .unwrap_err()
            .code,
        "OWNER_UI_REQUIRED"
    );
    assert!(f
        .router
        .0
        .generations
        .journal
        .automatic()
        .unwrap()
        .is_empty());
    host(&f, auto_routes::CONFIRM, json!({"token":q["token"]}))
        .await
        .unwrap();
    assert_eq!(
        host(&f, auto_routes::CONFIRM, json!({"token":q["token"]}))
            .await
            .unwrap_err()
            .code,
        "QUOTE_EXPIRED"
    );
    assert!(f.cloud.posts.lock().unwrap().is_empty());
}
#[tokio::test]
async fn automatic_no_grant_repeated_requests_pass_two_hundred_and_disable_stops_new_work() {
    let f = Fixture::new().await;
    assert_eq!(
        f.submit("automatic_off_0001").await.unwrap_err().code,
        "ALLOWANCE_REQUIRED"
    );
    let policy = enable(&f).await;
    for n in 0..21 {
        f.submit(&format!("automatic_paid_{n:05}")).await.unwrap();
    }
    let state = f.state().await;
    assert_eq!(state["allowance"]["spent"], 210);
    assert_eq!(state["allowance"]["unlimited"], true);
    assert_eq!(state["automaticId"], policy["id"]);
    host(&f, auto_routes::DISABLE, json!({"id":policy["id"]}))
        .await
        .unwrap();
    assert_eq!(
        f.submit("automatic_disabled1").await.unwrap_err().code,
        "ALLOWANCE_REQUIRED"
    );
    assert_eq!(f.cloud.posts.lock().unwrap().len(), 21);
}
#[tokio::test]
async fn automatic_invocation_waiting_on_authorization_cannot_use_a_reenabled_decision() {
    let f = Fixture::new().await;
    let policy = enable(&f).await;
    let lock = f.router.0.auth_lock.lock().await;
    let mut pending = Box::pin(f.submit("automatic_stale_001"));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(pending.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    host(&f, auto_routes::DISABLE, json!({"id":policy["id"]}))
        .await
        .unwrap();
    let p = f
        .router
        .0
        .generations
        .journal
        .automatic()
        .unwrap()
        .pop()
        .unwrap();
    f.router
        .0
        .generations
        .journal
        .set_automatic(&p.server, &p.account, &p.authorization, p.revision, true)
        .unwrap();
    drop(lock);
    assert_eq!(pending.await.unwrap_err().code, "AUTOMATIC_CHANGED");
    assert!(f.cloud.posts.lock().unwrap().is_empty());
    f.submit("automatic_fresh_001").await.unwrap();
}
#[tokio::test]
async fn automatic_enable_does_not_retarget_an_invocation_captured_while_off() {
    let f = Fixture::new().await;
    let lock = f.router.0.auth_lock.lock().await;
    let mut pending = Box::pin(f.submit("automatic_before_on1"));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(pending.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    f.router
        .0
        .generations
        .journal
        .set_automatic(SERVER, "account-one", &digest(b"gzdesktop_one"), 0, true)
        .unwrap();
    drop(lock);
    assert_eq!(pending.await.unwrap_err().code, "ALLOWANCE_REQUIRED");
    assert!(f.cloud.posts.lock().unwrap().is_empty());
    f.submit("automatic_after_on01").await.unwrap();
}
#[tokio::test]
async fn automatic_original_job_can_refund_after_disable_and_never_funds_a_finite_purse() {
    let f = Fixture::new().await;
    let p = enable(&f).await;
    let paid = f.submit("automatic_original01").await.unwrap();
    host(&f, auto_routes::DISABLE, json!({"id":p["id"]}))
        .await
        .unwrap();
    f.grant(50).await;
    f.cloud.refund.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        let read=f.invoke("chat-one","generation.job",json!({"requestId":"automatic_original01","automaticId":paid["state"]["automaticId"]})).await.unwrap();
        assert_eq!(read["state"]["allowance"]["spent"], 0);
        assert_eq!(read["state"]["authorizationCurrent"], false);
    }
    let finite = f.state().await;
    assert_eq!(finite["allowance"]["limit"], 50);
    assert_eq!(finite["allowance"]["spent"], 0);
    assert_eq!(finite["allowance"]["unlimited"], false);
}
#[tokio::test]
async fn automatic_login_change_requires_a_new_owner_opt_in_and_retains_spend() {
    let f = Fixture::new().await;
    enable(&f).await;
    f.submit("automatic_login_old1").await.unwrap();
    f.router
        .0
        .client
        .put_secret(SERVER, "token", Some("gzdesktop_new".into()))
        .unwrap();
    assert_eq!(
        f.submit("automatic_login_new1").await.unwrap_err().code,
        "ALLOWANCE_REQUIRED"
    );
    let status = host(&f, auto_routes::STATUS, json!({})).await.unwrap();
    assert_eq!(status["decisions"][0]["enabled"], false);
    assert_eq!(status["decisions"][0]["retainedEnabled"], true);
    enable(&f).await;
    let state = f.state().await;
    assert_eq!(state["allowance"]["spent"], 10);
    f.submit("automatic_login_new2").await.unwrap();
}
#[tokio::test]
async fn automatic_disable_during_price_read_blocks_the_paid_post() {
    let f = Arc::new(Fixture::new().await);
    let p = enable(&f).await;
    f.cloud.pause_wallet.store(true, Ordering::SeqCst);
    let f2 = f.clone();
    let pending = tokio::spawn(async move { f2.submit("automatic_price_wait1").await });
    f.cloud.entered.notified().await;
    host(&f, auto_routes::DISABLE, json!({"id":p["id"]}))
        .await
        .unwrap();
    f.cloud.release.notify_one();
    assert_eq!(
        pending.await.unwrap().unwrap_err().code,
        "AUTOMATIC_CHANGED"
    );
    assert!(f.cloud.posts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn automatic_quotes_are_bound_to_login_context_connection_and_plugin_lifetime() {
    let f = Fixture::new().await;
    for mode in ["context", "login", "disconnect", "disable"] {
        let quote = host(&f, auto_routes::QUOTE, json!({})).await.unwrap();
        let mut call = f.call(
            "chat-one",
            auto_routes::CONFIRM,
            json!({"token":quote["token"]}),
        );
        match mode {
            "context" => call.context.session_id = Some("chat-two".into()),
            "login" => f
                .router
                .0
                .client
                .put_secret(SERVER, "token", Some("gzdesktop_changed".into()))
                .unwrap(),
            "disconnect" => f.router.on_disconnect(f.wire.connection_id()),
            "disable" => {
                f.router.set_enabled(false);
                f.router.set_enabled(true);
            }
            _ => unreachable!(),
        }
        assert_eq!(
            f.router
                .automatic_answer(&call, f.wire.clone(), f.router.generation())
                .await
                .unwrap_err()
                .code,
            "QUOTE_EXPIRED"
        );
        assert!(f
            .router
            .0
            .generations
            .journal
            .automatic()
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn automatic_disconnected_settings_cannot_finish_a_wallet_review() {
    let f = Arc::new(Fixture::new().await);
    f.cloud.pause_wallet.store(true, Ordering::SeqCst);
    let other = f.clone();
    let pending = tokio::spawn(async move { host(&other, auto_routes::QUOTE, json!({})).await });
    f.cloud.entered.notified().await;
    f.wire.active.store(false, Ordering::SeqCst);
    f.router.on_disconnect(f.wire.connection_id());
    f.cloud.release.notify_one();
    assert_eq!(
        pending.await.unwrap().unwrap_err().code,
        "CONNECTION_CLOSED"
    );
    assert!(f.router.0.auto_reviews.lock().unwrap().is_empty());
}

#[tokio::test]
async fn automatic_retained_choice_can_be_disabled_after_logout() {
    let f = Fixture::new().await;
    let policy = enable(&f).await;
    f.router.0.client.put_secret(SERVER, "token", None).unwrap();
    host(&f, auto_routes::DISABLE, json!({"id":policy["id"]}))
        .await
        .unwrap();
    assert!(!f.router.0.generations.journal.automatic().unwrap()[0].enabled);
}

#[tokio::test]
async fn automatic_toolbox_expected_funding_cannot_switch_and_original_finite_jobs_stay_readable() {
    let f = Fixture::new().await;
    f.grant(50).await;
    f.submit("automatic_finite_old1").await.unwrap();
    let policy = enable(&f).await;
    let mut params = media("automatic_drift_0001", "tripo.text");
    params["expectedFunding"] = json!({"originalFinite":true});
    assert_eq!(
        f.invoke("chat-one", "generation.submit", params.clone())
            .await
            .unwrap_err()
            .code,
        "ALLOWANCE_CHANGED"
    );
    assert_eq!(f.cloud.posts.lock().unwrap().len(), 1);
    params["expectedFunding"] = json!({"automaticId":policy["id"]});
    f.invoke("chat-one", "generation.submit", params)
        .await
        .unwrap();
    f.cloud.refund.store(true, Ordering::SeqCst);
    let read = f
        .invoke(
            "chat-one",
            "generation.job",
            json!({"requestId":"automatic_finite_old1","originalFinite":true}),
        )
        .await
        .unwrap();
    assert_eq!(read["state"]["allowance"]["limit"], 50);
    assert_eq!(read["state"]["allowance"]["spent"], 0);
    assert_eq!(read["state"]["allowance"]["unlimited"], false);
    let original = f
        .invoke(
            "chat-one",
            "generation.allowance",
            json!({"originalRequestId":"automatic_finite_old1"}),
        )
        .await
        .unwrap();
    assert_eq!(original["allowance"]["limit"], 50);
    assert_eq!(original["history"].as_array().unwrap().len(), 2);
    assert_eq!(f.state().await["allowance"]["spent"], 10);
}

#[tokio::test]
async fn automatic_full_journal_history_pages_and_job_replies_fit_the_bridge() {
    let f = Fixture::new().await;
    let policy = enable(&f).await;
    f.submit("automatic_history_seed").await.unwrap();
    let path = f
        .router
        .0
        .client
        .state_dir
        .join("gear-zero-generation/journal.json");
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let original = stored["requests"][0].clone();
    stored["requests"] = json!((0..512)
        .map(|n| {
            let mut row = original.clone();
            row["requestId"] = json!(format!("automatic_full_{n:05}"));
            row["jobId"] = json!(format!("genjob_full_{n:05}"));
            row
        })
        .collect::<Vec<_>>());
    std::fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
    for offset in [0, 8, 504] {
        let state = f
            .invoke(
                "chat-one",
                "generation.allowance",
                json!({"historyOffset":offset}),
            )
            .await
            .unwrap();
        assert_eq!(state["historyTotal"], 512);
        assert_eq!(state["history"].as_array().unwrap().len(), 8);
        assert_eq!(state["allowance"]["requests"].as_array().unwrap().len(), 8);
        assert!(serde_json::to_vec(&state).unwrap().len() < 64 * 1024);
        if offset == 504 {
            assert!(state["historyNext"].is_null());
        } else {
            assert_eq!(state["historyNext"], offset + 8);
        }
    }
    let read = f
        .invoke(
            "chat-one",
            "generation.job",
            json!({"requestId":"automatic_full_00000","automaticId":policy["id"]}),
        )
        .await
        .unwrap();
    assert_eq!(read["request"]["requestId"], "automatic_full_00000");
    assert!(serde_json::to_vec(&read).unwrap().len() < 64 * 1024);
    assert_eq!(f.cloud.posts.lock().unwrap().len(), 1);
}
