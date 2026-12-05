use super::*;
use cadre_archive::{ArchiveError, HttpRequest, HttpResponse, HttpTransport};
const SERVER: &str = "http://127.0.0.1:8082";
const TOKEN: &str = "gzdesktop_test";
#[derive(Default)]
struct Commerce {
    price: AtomicU64,
    coins: AtomicU64,
    posts: AtomicU64,
    account: AtomicU64,
    lost: AtomicBool,
    hold: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    bodies: Mutex<Vec<Value>>,
}
#[async_trait::async_trait]
impl HttpTransport for Commerce {
    async fn send(&self, request: HttpRequest) -> std::result::Result<HttpResponse, ArchiveError> {
        let path = request
            .url
            .strip_prefix(&format!("{SERVER}/api/desktop"))
            .unwrap();
        let value = match (request.method, path) {
            ("GET", "/me?libraryPurchases=1") => {
                json!({"id":format!("account-{}",self.account.load(Ordering::SeqCst)),"name":"Owner","canBrowseGeneratedAssets":true,"capabilities":{"generatedAssets":1,"coinBilling":1}})
            }
            ("GET", "/wallet") => {
                json!({"coins":self.coins.load(Ordering::SeqCst),"policyRevision":1,"generationCoinCosts":{"image":2}})
            }
            ("GET", "/wallet/ledger") => {
                json!({"entries":[{"id":1,"amount":-7,"occurredAt":"2026-11-07","reason":"generated_asset_purchase"}]})
            }
            ("GET", "/generated-assets/genasset_one") => {
                json!({"assetId":"genasset_one","sha256":"a".repeat(64),"reuseEnabled":true,"downloadCoinCost":self.price.load(Ordering::SeqCst)})
            }
            ("POST", "/generated-assets/genasset_one/purchase") => {
                self.posts.fetch_add(1, Ordering::SeqCst);
                let body: Value = serde_json::from_slice(request.body.as_ref().unwrap()).unwrap();
                self.bodies.lock().unwrap().push(body);
                self.entered.notify_one();
                if self.hold.load(Ordering::SeqCst) {
                    self.release.notified().await;
                }
                if self.lost.load(Ordering::SeqCst) {
                    return Err(ArchiveError::Transport("reply lost".into()));
                }
                let charged = self.price.swap(0, Ordering::SeqCst);
                self.coins.fetch_sub(charged, Ordering::SeqCst);
                json!({"assetId":"genasset_one","charged":charged})
            }
            _ => panic!("unexpected request: {} {path}", request.method),
        };
        Ok(HttpResponse {
            status: 200,
            body: serde_json::to_vec(&value).unwrap(),
        })
    }
}
struct NoSessions;
impl crate::asset_studio::SessionWorkspaces for NoSessions {
    fn cwd_of(&self, _: &str) -> Option<String> {
        None
    }
}
fn fixture(root: &Path, cloud: Arc<Commerce>) -> Router {
    let authorizer = StudioAuthorizer::new(
        Arc::new(NoSessions),
        Arc::new(cadre_fs::FsAuthorizer::new(
            cadre_fs::FsRootSources::new().build(),
            Arc::new(|_| Some(Role::Owner)),
        )),
    );
    let client = Client {
        state_dir: root.into(),
        plugin_id: PLUGIN_ID,
        http: cloud,
        account_change_allowed: Arc::new(|_| Ok(())),
    };
    client
        .put_secret(SERVER, "token", Some(TOKEN.into()))
        .unwrap();
    let router = Router::new(
        Arc::new(authorizer),
        client,
        Arc::new(tokio::sync::Mutex::new(())),
    );
    router.set_enabled(true);
    router
        .0
        .views
        .lock()
        .unwrap()
        .extend([("owner".into(), 1), ("other-view".into(), 2)]);
    router
}
fn scope(router: &Router) -> PurchaseScope<'static> {
    PurchaseScope {
        server: SERVER,
        credential: TOKEN,
        owner: "owner",
        view: 1,
        generation: router.generation(),
    }
}
async fn quote(router: &Router) -> Result<Value> {
    router
        .purchase_quote(scope(router), &json!({"assetId":"genasset_one"}))
        .await
}
async fn confirm(router: &Router, quote: &Value) -> Result<Value> {
    router
        .purchase_confirm(scope(router), &json!({"token":quote["token"]}))
        .await
}
fn cloud() -> Arc<Commerce> {
    let cloud = Arc::new(Commerce::default());
    cloud.price.store(7, Ordering::SeqCst);
    cloud.coins.store(20, Ordering::SeqCst);
    cloud
}

#[tokio::test]
async fn exact_price_is_submitted_once_and_ownership_reconciles_without_a_post() {
    let root = tempfile::tempdir().unwrap();
    let cloud = cloud();
    let router = fixture(root.path(), cloud.clone());
    let review = quote(&router).await.unwrap();
    assert_eq!(review["cost"], 7);
    assert_eq!(cloud.posts.load(Ordering::SeqCst), 0);
    let result = confirm(&router, &review).await.unwrap();
    assert_eq!(result["charged"], 7);
    assert_eq!(
        *cloud.bodies.lock().unwrap(),
        vec![json!({"expectedCoinCost":7})]
    );
    assert_eq!(
        confirm(&router, &review).await.unwrap_err().code,
        "QUOTE_EXPIRED"
    );
    let next = quote(&router).await.unwrap();
    let owned = confirm(&router, &next).await.unwrap();
    assert_eq!(owned["reconciled"], true);
    assert_eq!(owned["charged"], 0);
    assert_eq!(cloud.posts.load(Ordering::SeqCst), 1);
    let wallet = router
        .coins_answer(
            SERVER,
            &json!({"id":"account-0","capabilities":{"coinBilling":1}}),
            "wallet.read",
        )
        .await
        .unwrap();
    assert_eq!(wallet["coins"], 13);
}
#[tokio::test]
async fn changed_price_balance_account_and_view_never_spend() {
    for change in [
        "price",
        "balance",
        "account",
        "view",
        "credential",
        "disabled",
    ] {
        let root = tempfile::tempdir().unwrap();
        let cloud = cloud();
        let router = fixture(root.path(), cloud.clone());
        let review = quote(&router).await.unwrap();
        match change {
            "price" => cloud.price.store(8, Ordering::SeqCst),
            "balance" => cloud.coins.store(0, Ordering::SeqCst),
            "account" => cloud.account.store(1, Ordering::SeqCst),
            "view" => {
                router.0.views.lock().unwrap().insert("owner".into(), 3);
            }
            "credential" => {
                router
                    .0
                    .client
                    .put_secret(SERVER, "token", Some("replacement".into()))
                    .unwrap();
            }
            "disabled" => router.set_enabled(false),
            _ => unreachable!(),
        }
        assert!(confirm(&router, &review).await.is_err(), "{change}");
        assert_eq!(cloud.posts.load(Ordering::SeqCst), 0, "{change}");
    }
}
#[tokio::test]
async fn lost_reply_and_restart_never_replay_a_purchase() {
    let root = tempfile::tempdir().unwrap();
    let cloud = cloud();
    cloud.lost.store(true, Ordering::SeqCst);
    let router = fixture(root.path(), cloud.clone());
    let review = quote(&router).await.unwrap();
    assert_eq!(
        confirm(&router, &review).await.unwrap_err().code,
        "PURCHASE_UNCERTAIN"
    );
    assert_eq!(quote(&router).await.unwrap_err().code, "PURCHASE_UNCERTAIN");
    drop(router);
    let reopened = fixture(root.path(), cloud.clone());
    assert_eq!(
        quote(&reopened).await.unwrap_err().code,
        "PURCHASE_UNCERTAIN"
    );
    cloud.price.store(0, Ordering::SeqCst);
    let review = quote(&reopened).await.unwrap();
    assert_eq!(
        confirm(&reopened, &review).await.unwrap()["reconciled"],
        true
    );
    assert_eq!(cloud.posts.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn parallel_views_cannot_submit_two_purchases_or_change_the_account_mid_submit() {
    let root = tempfile::tempdir().unwrap();
    let cloud = cloud();
    cloud.hold.store(true, Ordering::SeqCst);
    let router = fixture(root.path(), cloud.clone());
    let first = quote(&router).await.unwrap();
    let other = router
        .purchase_quote(
            PurchaseScope {
                owner: "other-view",
                view: 2,
                ..scope(&router)
            },
            &json!({"assetId":"genasset_one"}),
        )
        .await
        .unwrap();
    let pending = tokio::spawn({
        let router = router.clone();
        async move { confirm(&router, &first).await }
    });
    tokio::time::timeout(Duration::from_secs(5), cloud.entered.notified())
        .await
        .unwrap();
    assert!(router.0.auth_lock.try_lock().is_err());
    let denied = router
        .purchase_confirm(
            PurchaseScope {
                owner: "other-view",
                view: 2,
                ..scope(&router)
            },
            &json!({"token":other["token"]}),
        )
        .await
        .unwrap_err();
    assert_eq!(denied.code, "BUSY");
    cloud.release.notify_one();
    pending.await.unwrap().unwrap();
    assert_eq!(cloud.posts.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn view_closure_during_submit_keeps_account_receipt_and_intent() {
    let root = tempfile::tempdir().unwrap();
    let cloud = cloud();
    cloud.hold.store(true, Ordering::SeqCst);
    let router = fixture(root.path(), cloud.clone());
    let review = quote(&router).await.unwrap();
    let pending = tokio::spawn({
        let router = router.clone();
        async move { confirm(&router, &review).await }
    });
    tokio::time::timeout(Duration::from_secs(5), cloud.entered.notified())
        .await
        .unwrap();
    router.0.views.lock().unwrap().clear();
    cloud.release.notify_one();
    let result = pending.await.unwrap().unwrap();
    assert_eq!(result["charged"], 7);
    assert_eq!(
        std::fs::read_dir(root.path().join("gear-zero-purchase-intents"))
            .unwrap()
            .count(),
        1
    );
}

#[tokio::test]
async fn expired_and_wrong_origin_tokens_never_submit() {
    for change in ["expired", "origin", "owner"] {
        let root = tempfile::tempdir().unwrap();
        let cloud = cloud();
        let router = fixture(root.path(), cloud.clone());
        let review = quote(&router).await.unwrap();
        if change == "expired" {
            router
                .0
                .purchases
                .quotes
                .lock()
                .unwrap()
                .get_mut(review["token"].as_str().unwrap())
                .unwrap()
                .expires = Instant::now();
        }
        let mut context = scope(&router);
        if change == "origin" {
            context.server = "https://gearzero.ai";
        }
        if change == "owner" {
            context.owner = "other-view";
            context.view = 2;
        }
        let error = router
            .purchase_confirm(context, &json!({"token":review["token"]}))
            .await
            .unwrap_err();
        assert_eq!(error.code, "QUOTE_EXPIRED");
        assert_eq!(cloud.posts.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn unreadable_intent_storage_prevents_submission() {
    let root = tempfile::tempdir().unwrap();
    let cloud = cloud();
    let router = fixture(root.path(), cloud.clone());
    let review = quote(&router).await.unwrap();
    std::fs::write(root.path().join("gear-zero-purchase-intents"), b"blocked").unwrap();
    assert_eq!(
        confirm(&router, &review).await.unwrap_err().code,
        "PURCHASE_STORAGE"
    );
    assert_eq!(cloud.posts.load(Ordering::SeqCst), 0);
}
