use super::*;
use crate::plugins::ServicePlugin as _;
use cadre_daemon::{
    testing::{FakeAdapter, FakeAdapterOptions},
    AdapterRegistry, Deps,
};
use cadre_fs::{CallerIdentity, FsAuthorizer, FsRootSources, RootSource};
use cadre_protocol::generated::{DaemonEvent, PluginContextRef, Vendor};
struct Wire {
    connection: String,
    identity: CallerIdentity,
    events: Mutex<Vec<DaemonEvent>>,
}
impl ReplyContext for Wire {
    fn connection_id(&self) -> &str {
        &self.connection
    }
    fn identity(&self) -> Option<&CallerIdentity> {
        Some(&self.identity)
    }
    fn reply(&self, event: DaemonEvent) {
        self.events.lock().unwrap().push(event);
    }
}
struct Harness {
    fixture: super::super::tests::Fixture,
    router: Router,
    adapter: Arc<FakeAdapter>,
    wire: Arc<Wire>,
    role: Arc<Mutex<Option<Role>>>,
    _config: tempfile::TempDir,
}
impl Harness {
    fn new(stop_error: Option<String>) -> Self {
        Self::options(stop_error, None)
    }
    fn options(stop_error: Option<String>, send_error: Option<String>) -> Self {
        let fixture = super::super::tests::Fixture::new();
        let config = tempfile::tempdir().unwrap();
        let adapter = FakeAdapter::new(FakeAdapterOptions {
            id: "codex-app-server".into(),
            vendor: Some(Vendor::Codex),
            keep_open: true,
            stop_error,
            send_error,
            ..FakeAdapterOptions::default()
        });
        let mut registry = AdapterRegistry::new();
        registry.register(adapter.clone());
        let manager = cadre_daemon::SessionManager::new(Deps::new(Arc::new(registry)));
        let root = fixture.root.to_string_lossy().to_string();
        let session_manager = manager.clone();
        let sources = FsRootSources::new()
            .sessions(move || {
                session_manager
                    .list_session_summaries()
                    .into_iter()
                    .map(|session| RootSource::new(session.session_id, session.cwd))
                    .collect()
            })
            .projects(move || vec![RootSource::new("project", root.clone())])
            .build();
        let role = Arc::new(Mutex::new(Some(Role::Owner)));
        let current_role = role.clone();
        let auth = StudioAuthorizer::new(
            Arc::new(crate::asset_studio::ManagerSessions(manager.clone().into())),
            Arc::new(FsAuthorizer::new(
                sources,
                Arc::new(move |_| *current_role.lock().unwrap()),
            )),
        );
        let router = Router::new(auth, manager, config.path().join("config"));
        router.set_enabled(true);
        let wire = Arc::new(Wire {
            connection: "local-test".into(),
            identity: CallerIdentity {
                user_id: "owner".into(),
                name: "Local Owner".into(),
            },
            events: Mutex::new(vec![]),
        });
        let events = wire.clone();
        router.0.manager.on_event(move |event| events.reply(event));
        Self {
            fixture,
            router,
            adapter,
            wire,
            role,
            _config: config,
        }
    }
    fn call(&self, method: &str, params: Value) -> PluginCall {
        PluginCall {
            r#type: "plugin.call".into(),
            request_id: Some(Uuid::new_v4().to_string()),
            plugin_id: PLUGIN_ID.into(),
            contribution_id: "cadre.project-coordinator.service".into(),
            instance_id: Some("test".into()),
            context: PluginContextRef {
                machine_id: "machine".into(),
                session_id: None,
                workspace_path: Some(self.fixture.root.to_string_lossy().into()),
            },
            method: method.into(),
            params: Some(params),
        }
    }
    async fn answer(&self, method: &str, params: Value) -> StudioResult<Value> {
        self.router
            .answer(
                &self.call(method, params),
                self.wire.clone(),
                self.router.generation(),
                Pending::new(self.router.0.clone(), self.wire.connection_id()),
            )
            .await
    }
    async fn answer_editor(&self, method: &str, params: Value) -> StudioResult<Value> {
        let mut call = self.call(method, params);
        call.contribution_id = "cadre.project-coordinator.editor".into();
        self.router
            .answer(
                &call,
                self.wire.clone(),
                self.router.generation(),
                Pending::new(self.router.0.clone(), self.wire.connection_id()),
            )
            .await
    }
    async fn create(&self) -> Thread {
        serde_json::from_value(self.answer("thread.create",json!({"operationId":Uuid::new_v4(),"title":"Improve movement","vendor":"codex","prompt":"Improve movement, commit and test."})).await.unwrap()).unwrap()
    }
    async fn mutate(&self, method: &str, t: &Thread) -> StudioResult<Thread> {
        self.answer(method, json!({"id":t.id,"revision":t.revision}))
            .await
            .and_then(|value| serde_json::from_value(value).map_err(|e| error(&message(e))))
    }
}
#[tokio::test]
async fn real_dispatch_attributes_input_and_parallel_workers_hold_shared_custody_until_all_stop() {
    let h = Harness::new(None);
    let first = h.create().await;
    let first = h
        .mutate("thread.dispatch", &first)
        .await
        .unwrap_or_else(|e| panic!("{e:?} events={:?}", h.wire.events.lock().unwrap()));
    let second = h.create().await;
    let second = h.mutate("thread.dispatch", &second).await.unwrap();
    assert_eq!(first.turns[0].outcome, "input-accepted");
    assert_eq!(h.adapter.live_agents().now, 2);
    assert_eq!(h.adapter.sessions().len(), 2);
    assert!(h
        .adapter
        .sessions()
        .iter()
        .all(|session| session.sent() == ["Improve movement, commit and test."]));
    assert!(h.wire.events.lock().unwrap().iter().any(|event|matches!(event,DaemonEvent::SessionEvent(event) if event.event.data.as_ref().is_some_and(|data|data["pluginOrigin"]["pluginId"]==PLUGIN_ID))));
    let services = h.router.services().unwrap();
    let runs = services.journal.list().unwrap();
    let run = runs
        .iter()
        .find(|run| run.phase != build_runs::Phase::Closed)
        .unwrap();
    assert_eq!(run.admission.purpose, build_runs::Purpose::Coordinator);
    assert_eq!(run.sessions.len(), 2);
    let t = h.mutate("thread.checkpoint", &first).await.unwrap();
    assert!(t.turns[0].after.is_some());
    assert_eq!(h.adapter.live_agents().now, 1);
    assert!(services
        .journal
        .list()
        .unwrap()
        .iter()
        .any(|run| run.phase != build_runs::Phase::Closed));
    h.mutate("thread.checkpoint", &second).await.unwrap();
    assert_eq!(h.adapter.live_agents().now, 0);
    assert!(services
        .journal
        .list()
        .unwrap()
        .iter()
        .all(|run| run.phase == build_runs::Phase::Closed));
}
#[tokio::test]
async fn native_stop_failure_keeps_worker_and_custody_and_blocks_checkpoint() {
    let h = Harness::new(Some("still writing".into()));
    let t = h.create().await;
    let t = h.mutate("thread.dispatch", &t).await.unwrap();
    assert!(h
        .mutate("thread.checkpoint", &t)
        .await
        .unwrap_err()
        .message
        .contains("still writing"));
    assert_eq!(h.adapter.live_agents().now, 1);
    assert!(h
        .router
        .services()
        .unwrap()
        .journal
        .list()
        .unwrap()
        .iter()
        .any(|run| run.phase != build_runs::Phase::Closed));
    let list: Project =
        serde_json::from_value(h.answer("thread.list", json!({})).await.unwrap()).unwrap();
    assert!(list.threads[0].turns[0].after.is_none());
    assert!(h.mutate("thread.preview", &t).await.is_err());
}
#[tokio::test]
async fn stale_or_repeated_dispatch_does_not_send_twice() {
    let h = Harness::new(None);
    let t = h.create().await;
    let working = h.mutate("thread.dispatch", &t).await.unwrap();
    assert!(h.mutate("thread.dispatch", &t).await.is_err());
    assert!(h.mutate("thread.dispatch", &working).await.is_err());
    assert_eq!(h.adapter.live_agents().now, 1);
    assert_eq!(h.adapter.last_session().unwrap().sent().len(), 1);
    h.mutate("thread.checkpoint", &working).await.unwrap();
}
#[tokio::test]
async fn disconnect_and_generation_changes_refuse_admission_before_side_effects() {
    let h = Harness::new(None);
    let pending = Pending::new(h.router.0.clone(), h.wire.connection_id());
    h.router.on_disconnect(h.wire.connection_id());
    assert!(h
        .router
        .answer(
            &h.call("thread.list", json!({})),
            h.wire.clone(),
            h.router.generation(),
            pending
        )
        .await
        .is_err());
    let generation = h.router.generation();
    h.router.set_enabled(false);
    assert!(h
        .router
        .answer(
            &h.call("thread.list", json!({})),
            h.wire.clone(),
            generation,
            Pending::new(h.router.0.clone(), h.wire.connection_id())
        )
        .await
        .is_err());
    assert!(h.adapter.sessions().is_empty());
}
#[tokio::test]
async fn relays_and_forged_workspaces_are_denied() {
    let h = Harness::new(None);
    let relay = Arc::new(Wire {
        connection: "relay:machine:owner".into(),
        identity: h.wire.identity.clone(),
        events: Mutex::new(vec![]),
    });
    assert!(h
        .router
        .answer(
            &h.call("thread.list", json!({})),
            relay.clone(),
            h.router.generation(),
            Pending::new(h.router.0.clone(), relay.connection_id())
        )
        .await
        .is_err());
    let mut forged = h.call("thread.list", json!({}));
    forged.context.workspace_path = Some(h._config.path().to_string_lossy().into());
    assert!(h
        .router
        .answer(
            &forged,
            h.wire.clone(),
            h.router.generation(),
            Pending::new(h.router.0.clone(), h.wire.connection_id())
        )
        .await
        .is_err());
}
#[tokio::test]
async fn shared_timed_build_custody_refuses_coordinator_creation() {
    let h = Harness::new(None);
    let services = h.router.services().unwrap();
    let mut admission = build_admission(&h.fixture.root);
    admission.owner = "owner".into();
    services.journal.reserve(admission).unwrap();
    assert!(h.answer("thread.create",json!({"operationId":Uuid::new_v4(),"title":"blocked","vendor":"codex","prompt":"do work"})).await.unwrap_err().message.contains("another unfinished"));
    assert!(h.adapter.sessions().is_empty());
}
#[tokio::test]
async fn same_project_custody_from_another_runtime_cannot_be_extended() {
    let h = Harness::new(None);
    let services = h.router.services().unwrap();
    let other = RunStore::open(
        h._config.path().join("config/build-custody"),
        Uuid::new_v4(),
    )
    .unwrap();
    let mut admission = build_admission(&h.fixture.root);
    admission.purpose = build_runs::Purpose::Coordinator;
    admission.owner = "owner".into();
    other.reserve(admission).unwrap();
    assert!(h.answer("thread.create",json!({"operationId":Uuid::new_v4(),"title":"blocked","vendor":"codex","prompt":"do work"})).await.is_err());
    assert!(services
        .engine
        .list(&h.fixture.root)
        .await
        .unwrap()
        .threads
        .is_empty());
}

fn build_admission(root: &Path) -> Admission {
    Admission {
        purpose: build_runs::Purpose::Build,
        operation_id: Uuid::new_v4(),
        owner: "owner".into(),
        conversation_session_id: "conversation".into(),
        project_root: root.to_string_lossy().into(),
        snapshot_sha256: "a".repeat(64),
        limits: Limits {
            working_ms: 60_000,
            wrap_ms: 1000,
            parallel_workers: 8,
        },
    }
}

#[tokio::test]
async fn refused_native_input_retains_target_and_is_never_resent() {
    let h = Harness::options(None, Some("input refused".into()));
    let t = h.create().await;
    assert!(h
        .mutate("thread.dispatch", &t)
        .await
        .unwrap_err()
        .message
        .contains("acceptance is uncertain"));
    let project: Project =
        serde_json::from_value(h.answer("thread.list", json!({})).await.unwrap()).unwrap();
    let t = &project.threads[0];
    assert_eq!(t.turns[0].outcome, "input-uncertain");
    assert!(t.turns[0].session_id.is_some());
    assert!(h.mutate("thread.dispatch", t).await.is_err());
    assert_eq!(h.adapter.starts().len(), 1);
    h.mutate("thread.checkpoint", t).await.unwrap();
    assert_eq!(h.adapter.live_agents().now, 0);
}
#[tokio::test]
async fn disconnect_observed_after_spawn_stops_before_sending_any_input() {
    let h = Harness::new(None);
    let t = h.create().await;
    let router = h.router.clone();
    let connection = h.wire.connection.clone();
    h.router
        .0
        .manager
        .on_event(move |_| router.on_disconnect(&connection));
    assert!(h.mutate("thread.dispatch", &t).await.is_err());
    assert_eq!(h.adapter.starts().len(), 1);
    assert!(h.adapter.last_session().unwrap().sent().is_empty());
    assert_eq!(h.adapter.live_agents().now, 0);
    assert!(h
        .router
        .services()
        .unwrap()
        .journal
        .list()
        .unwrap()
        .iter()
        .all(|run| run.phase == build_runs::Phase::Closed));
}
#[tokio::test]
async fn worker_context_can_record_project_notes_after_original_anchor_is_reauthorized() {
    let h = Harness::new(None);
    let t = h.create().await;
    let t = h.mutate("thread.dispatch", &t).await.unwrap();
    let mut call = h.call(
        "thread.note",
        json!({"id":t.id,"revision":t.revision,"kind":"progress","text":"Movement implemented"}),
    );
    call.context.session_id = t.turns[0].session_id.clone();
    call.context.workspace_path = None;
    let result = h
        .router
        .answer(
            &call,
            h.wire.clone(),
            h.router.generation(),
            Pending::new(h.router.0.clone(), h.wire.connection_id()),
        )
        .await
        .unwrap_or_else(|e| {
            panic!(
                "{e:?} summaries={:?} root={:?} worktree={:?}",
                h.router.0.manager.list_session_summaries(),
                h.fixture.root,
                t.worktree
            )
        });
    let t: Thread = serde_json::from_value(result).unwrap();
    assert_eq!(t.notes[0].text, "Movement implemented");
    h.mutate("thread.checkpoint", &t).await.unwrap();
}
#[tokio::test]
async fn explicit_manual_shutdown_reconciles_prior_runtime_custody_without_resending() {
    let h = Harness::new(None);
    let t = h.create().await;
    let engine = &h.router.services().unwrap().engine;
    let reserved = engine
        .reserve_dispatch(&h.fixture.root, t.id, t.revision)
        .await
        .unwrap();
    let other = RunStore::open(
        h._config.path().join("config/build-custody"),
        Uuid::new_v4(),
    )
    .unwrap();
    let mut admission = build_admission(&h.fixture.root);
    admission.purpose = build_runs::Purpose::Coordinator;
    other.reserve(admission).unwrap();
    assert!(h.mutate("thread.checkpoint", &reserved).await.is_err());
    assert!(h
        .answer(
            "thread.reconcile",
            json!({"id":t.id,"revision":reserved.revision,"confirmation":"yes"})
        )
        .await
        .is_err());
    let result=h.answer("thread.reconcile",json!({"id":t.id,"revision":reserved.revision,"confirmation":"I stopped every worker process for this project"})).await.unwrap();
    let reconciled: Thread = serde_json::from_value(result).unwrap();
    assert_eq!(reconciled.turns[0].outcome, "manually-reconciled");
    let checkpoint = h.mutate("thread.checkpoint", &reconciled).await.unwrap();
    assert!(checkpoint.turns[0].after.is_some());
    assert!(h.adapter.starts().is_empty());
}
#[tokio::test]
async fn every_mutation_refuses_another_operations_project_custody_before_effects() {
    let h = Harness::new(None);
    let t = h.create().await;
    h.router
        .services()
        .unwrap()
        .journal
        .reserve(build_admission(&h.fixture.root))
        .unwrap();
    for method in [
        "thread.note",
        "thread.checkpoint",
        "thread.adopt",
        "thread.resolve",
        "thread.reopen",
        "thread.delete",
        "thread.preview",
        "thread.turn",
    ] {
        assert!(h.answer(method,json!({"id":t.id,"revision":t.revision,"kind":"progress","text":"should not persist","prompt":"blocked","operationId":Uuid::new_v4()})).await.is_err(),"{method}");
    }
    let project = h
        .router
        .services()
        .unwrap()
        .engine
        .list(&h.fixture.root)
        .await
        .unwrap();
    assert_eq!(project.threads[0].revision, t.revision);
    assert!(project.threads[0].notes.is_empty());
}

async fn ordinary_writer(h: &Harness, cwd: &Path) -> String {
    let command = serde_json::from_value(
        json!({"type":"session.spawn","machineId":"machine","vendor":"codex","cwd":cwd,"args":{}}),
    )
    .unwrap();
    h.router
        .0
        .manager
        .spawn_correlated(command, &native_context(h.wire.clone()))
        .await
        .unwrap()
}

#[tokio::test]
async fn managed_thread_writer_blocks_checkpoint_preview_and_manual_reconciliation() {
    let h = Harness::new(None);
    let t = h.create().await;
    let session = ordinary_writer(&h, &t.worktree).await;
    for method in ["thread.checkpoint", "thread.preview", "thread.resolve"] {
        assert!(h.mutate(method, &t).await.is_err(), "{method}");
    }
    assert!(h.answer("thread.reconcile",json!({"id":t.id,"revision":t.revision,"confirmation":"I stopped every worker process for this project"})).await.is_err());
    h.router.0.manager.stop_checked(&session).await.unwrap();
    h.mutate("thread.checkpoint", &t).await.unwrap();
}

#[tokio::test]
async fn original_project_writer_blocks_landing_and_unique_worker_blocks_ordinary_spawn() {
    let h = Harness::new(None);
    let t = h.create().await;
    let running = h.mutate("thread.dispatch", &t).await.unwrap();
    let command = serde_json::from_value(json!({"type":"session.spawn","machineId":"machine","vendor":"codex","cwd":t.worktree,"args":{}})).unwrap();
    assert!(h
        .router
        .0
        .manager
        .spawn_correlated(command, &native_context(h.wire.clone()))
        .await
        .is_none());
    let t = h.mutate("thread.checkpoint", &running).await.unwrap();
    super::super::tests::commit(&t.worktree, "feature.txt", "feature\n");
    let t = h.mutate("thread.checkpoint", &t).await.unwrap();
    let t = h.mutate("thread.preview", &t).await.unwrap();
    let session = ordinary_writer(&h, &h.fixture.root).await;
    assert!(h
        .answer(
            "thread.land",
            json!({"id":t.id,"revision":t.revision,"ticket":t.landing.as_ref().unwrap().id})
        )
        .await
        .is_err());
    h.router.0.manager.stop_checked(&session).await.unwrap();
    let landed = h
        .answer(
            "thread.land",
            json!({"id":t.id,"revision":t.revision,"ticket":t.landing.as_ref().unwrap().id}),
        )
        .await
        .unwrap();
    assert_eq!(landed["landing"]["applied"], true);
}

#[tokio::test]
async fn nested_first_effect_rechecks_disconnect_disable_owner_role_and_native_writer() {
    use super::super::tests::{commit, git_cmd};
    for revoke in ["disconnect", "disable", "role", "writer"] {
        let h = Harness::new(None);
        let root = h.fixture.root.canonicalize().unwrap();
        let child = root.join("game");
        std::fs::create_dir(&child).unwrap();
        git_cmd(&child, &["init", "-b", "nested-main"]);
        git_cmd(&child, &["config", "user.email", "nested@example.test"]);
        git_cmd(&child, &["config", "user.name", "Nested Test"]);
        commit(&child, "index.html", "original nested files\n");
        git_cmd(&root, &["add", "game"]);
        git_cmd(&root, &["commit", "-m", "nested project"]);
        let before = git_cmd(&root, &["rev-parse", "HEAD"]);
        let reviewed = h.answer("nested.review", json!({})).await.unwrap();
        h.answer_editor("nested.accept", json!({"id":reviewed["id"]}))
            .await
            .unwrap();
        let t = h.create().await;
        commit(&t.worktree, "game/index.html", "candidate nested files\n");
        let t = h.mutate("thread.checkpoint", &t).await.unwrap();
        let t = h.mutate("thread.preview", &t).await.unwrap();
        let index = std::fs::read(root.join(".git/index")).unwrap();
        let exclude = std::fs::read(root.join(".git/info/exclude")).unwrap();
        let barrier =
            super::super::git::test_barriers::Barrier::install_command(&root, "update-index", 1);
        let router = h.router.clone();
        let wire = h.wire.clone();
        let mut call = h.call(
            "thread.land",
            json!({"id":t.id,"revision":t.revision,"ticket":t.landing.as_ref().unwrap().id}),
        );
        call.contribution_id = "cadre.project-coordinator.editor".into();
        let pending = Pending::new(router.0.clone(), wire.connection_id());
        let generation = router.generation();
        let task =
            tokio::spawn(async move { router.answer(&call, wire, generation, pending).await });
        tokio::time::timeout(std::time::Duration::from_secs(30), barrier.reached())
            .await
            .unwrap();
        match revoke {
            "disconnect" => {
                h.router.on_disconnect(h.wire.connection_id());
            }
            "disable" => {
                h.router.set_enabled(false);
            }
            "role" => {
                *h.role.lock().unwrap() = None;
            }
            "writer" => {
                let command = serde_json::from_value(json!({"type":"session.spawn","machineId":"machine","vendor":"codex","cwd":root,"args":{}})).unwrap();
                assert!(
                    h.router
                        .0
                        .manager
                        .spawn_correlated(command, &native_context(h.wire.clone()))
                        .await
                        .is_none(),
                    "native writer must not enter an exclusively held original checkout"
                );
                h.router.on_disconnect(h.wire.connection_id());
            }
            _ => unreachable!(),
        };
        barrier.release();
        assert!(task.await.unwrap().is_err(), "{revoke}");
        assert_eq!(
            std::fs::read(root.join(".git/index")).unwrap(),
            index,
            "{revoke}"
        );
        assert_eq!(
            std::fs::read(root.join(".git/info/exclude")).unwrap(),
            exclude,
            "{revoke}"
        );
        assert_eq!(git_cmd(&root, &["rev-parse", "HEAD"]), before, "{revoke}");
        assert!(child.join(".git").exists(), "{revoke}");
        assert!(!child.join(".git.cadre-backup").exists(), "{revoke}");
        assert!(!root.join(".git/index.lock").exists(), "{revoke}");
    }
}

#[test]
fn nested_inspection_has_read_only_native_service_metadata() {
    let h = Harness::new(None);
    assert_eq!(
        crate::plugins::ServicePlugin::writes(&h.router, "nested.inspect"),
        Some(false)
    );
    for method in ["nested.review", "nested.accept", "nested.reconcile"] {
        assert_eq!(
            crate::plugins::ServicePlugin::writes(&h.router, method),
            Some(true)
        );
    }
}

#[tokio::test]
async fn model_service_cannot_grant_nested_consent_reconcile_or_first_conversion() {
    use super::super::tests::{commit, git_cmd};
    let h = Harness::new(None);
    let root = h.fixture.root.canonicalize().unwrap();
    let child = root.join("game");
    std::fs::create_dir(&child).unwrap();
    git_cmd(&child, &["init", "-b", "nested-main"]);
    git_cmd(&child, &["config", "user.email", "nested@example.test"]);
    git_cmd(&child, &["config", "user.name", "Nested Test"]);
    commit(&child, "index.html", "original nested files\n");
    git_cmd(&root, &["add", "game"]);
    git_cmd(&root, &["commit", "-m", "nested project"]);
    let original = git_cmd(&root, &["rev-parse", "HEAD"]);
    let index = std::fs::read(root.join(".git/index")).unwrap();
    let reviewed = h.answer("nested.review", json!({})).await.unwrap();
    let error = h
        .answer("nested.accept", json!({"id":reviewed["id"]}))
        .await
        .unwrap_err();
    assert!(error.message.contains("owner's interface"), "{error:?}");
    let error = h.answer("nested.reconcile", json!({"id":reviewed["id"],"outcome":"original-restored","confirmation":"I inspected this nested landing and stopped every project worker"})).await.unwrap_err();
    assert!(error.message.contains("owner's interface"), "{error:?}");
    assert_eq!(
        h.answer("nested.inspect", json!({})).await.unwrap()["snapshot"]["phase"],
        "reviewed"
    );
    h.answer_editor("nested.accept", json!({"id":reviewed["id"]}))
        .await
        .unwrap();
    let t = h.create().await;
    commit(&t.worktree, "game/index.html", "candidate nested files\n");
    let t = h.mutate("thread.checkpoint", &t).await.unwrap();
    let t = h.mutate("thread.preview", &t).await.unwrap();
    let params = json!({"id":t.id,"revision":t.revision,"ticket":t.landing.as_ref().unwrap().id});
    let error = h.answer("thread.land", params.clone()).await.unwrap_err();
    assert!(
        error.message.contains("explicit owner-confirmed"),
        "{error:?}"
    );
    assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(git_cmd(&root, &["rev-parse", "HEAD"]), original);
    assert!(child.join(".git").exists());
    assert!(!child.join(".git.cadre-backup").exists());
    let t = h.mutate("thread.preview", &t).await.unwrap();
    h.answer_editor(
        "thread.land",
        json!({"id":t.id,"revision":t.revision,"ticket":t.landing.as_ref().unwrap().id}),
    )
    .await
    .unwrap();
    assert!(child.join(".git.cadre-backup").exists());
}
