//! Synthetic native turns exercise the real journal/Git/check/landing scheduler. Separate tests
//! below exercise SessionManager attribution; neither category is a live-provider result.
use super::*;
use crate::build_execution::native::{Activity, Native};
use crate::build_runs;
use crate::plugins::ServicePlugin as _;
use cadre_daemon::{AdapterRegistry, Deps};
use cadre_fs::{CallerIdentity, FsAuthorizer, FsRootSources, RootSource};
use cadre_protocol::generated::{DaemonEvent, PluginContextRef};
use std::sync::atomic::AtomicUsize;

struct Wire {
    identity: CallerIdentity,
}
impl ReplyContext for Wire {
    fn connection_id(&self) -> &str {
        "local-build-test"
    }
    fn identity(&self) -> Option<&CallerIdentity> {
        Some(&self.identity)
    }
    fn reply(&self, _event: DaemonEvent) {}
}
#[derive(Default)]
struct Scripted {
    states: Arc<Mutex<HashMap<String, Activity>>>,
    starts: Mutex<Vec<(Uuid, TaskRole)>>,
    peak: Arc<AtomicUsize>,
    keep_workers: AtomicBool,
    keep_reviews: AtomicBool,
    stop_error: AtomicBool,
    stop_delay_ms: AtomicUsize,
    escape: AtomicBool,
}
#[async_trait::async_trait]
impl Native for Scripted {
    async fn launch(
        &self,
        record: &Record,
        task: &Task,
        _prompt: &str,
        _ctx: Arc<dyn ReplyContext>,
        cancel: Arc<AtomicBool>,
        admit: crate::build_execution::native::Admission,
    ) -> Result<bool> {
        if cancel.load(Ordering::SeqCst) || !admit().await? {
            return Ok(false);
        }
        self.starts.lock().unwrap().push((task.id, task.role));
        let root = &task.thread.as_ref().unwrap().worktree;
        match task.role {
            TaskRole::Lead => std::fs::write(
                root.join(".cadre-build-plan.json"),
                serde_json::to_vec(&Plan {
                    summary: "Two disjoint required features".into(),
                    outcomes: vec!["Left feature".into(), "Right feature".into()],
                    parts: vec![part("left"), part("right")],
                })
                .unwrap(),
            )
            .unwrap(),
            TaskRole::Review => {
                let repairs=record.plan.as_ref().unwrap().parts.iter().filter(|part|!record.tasks.iter().any(|task|task.part.as_ref().is_some_and(|owned|owned.id==part.id)&&task.phase==TaskPhase::Integrated)).map(|part|RepairRequest{part_id:part.id.clone(),prompt:"Finish and commit the still-required part within its original ownership.".into()}).collect::<Vec<_>>();
                std::fs::write(
                    root.join(".cadre-build-review.json"),
                    serde_json::to_vec(&Review {
                        complete: repairs.is_empty(),
                        summary: "Inspected required parts against retained integration".into(),
                        repairs,
                    })
                    .unwrap(),
                )
                .unwrap();
            }
            TaskRole::Worker | TaskRole::Repair => {
                let file = format!("{}.txt", task.part.as_ref().unwrap().id);
                std::fs::write(root.join(&file), "implemented\n").unwrap();
                if self.escape.load(Ordering::SeqCst) {
                    std::fs::write(root.join("outside.txt"), "escape").unwrap();
                }
                git(root, &["add", "--all"]);
                git(
                    root,
                    &[
                        "-c",
                        "core.hooksPath=/dev/null",
                        "-c",
                        "commit.gpgSign=false",
                        "commit",
                        "--allow-empty",
                        "-m",
                        "implement part",
                    ],
                );
            }
        }
        let session = task.session_id.as_ref().unwrap().clone();
        let worker = matches!(task.role, TaskRole::Worker | TaskRole::Repair);
        let mut states = self.states.lock().unwrap();
        states.insert(
            session.clone(),
            if worker || (task.role == TaskRole::Review && self.keep_reviews.load(Ordering::SeqCst))
            {
                Activity::Running
            } else {
                Activity::Idle
            },
        );
        self.peak.fetch_max(
            states
                .values()
                .filter(|state| **state == Activity::Running)
                .count(),
            Ordering::SeqCst,
        );
        drop(states);
        if worker && !self.keep_workers.load(Ordering::SeqCst) {
            let states = self.states.clone();
            let peak = self.peak.load(Ordering::SeqCst);
            let peak_ref = self.peak.clone();
            tokio::spawn(async move {
                // Keep the first worker running long enough for a second parallel worker to be
                // dispatched even when Git worktree creation is slow (e.g. Windows), then
                // settle once parallel overlap has been observed or the fallback bound elapses.
                let deadline = std::time::Instant::now()
                    + std::time::Duration::from_millis(if cfg!(windows) { 10_000 } else { 2_000 });
                while std::time::Instant::now() < deadline {
                    if peak_ref.load(Ordering::SeqCst) >= 2 && peak < 2 {
                        break;
                    }
                    if peak >= 2 {
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                if let Some(state) = states.lock().unwrap().get_mut(&session) {
                    *state = Activity::Idle;
                }
            });
        }
        Ok(true)
    }
    async fn stop(&self, session: &str) -> Result<()> {
        tokio::time::sleep(std::time::Duration::from_millis(
            self.stop_delay_ms.load(Ordering::SeqCst) as u64,
        ))
        .await;
        if self.stop_error.load(Ordering::SeqCst) {
            return Err("synthetic unsettled native writer".into());
        }
        self.states.lock().unwrap().remove(session);
        Ok(())
    }
    fn activity(&self, session: &str) -> Activity {
        self.states
            .lock()
            .unwrap()
            .get(session)
            .cloned()
            .unwrap_or(Activity::Ended)
    }
}
fn part(id: &str) -> Part {
    Part {
        id: id.into(),
        title: format!("{id} feature"),
        prompt: format!("Implement {id} feature"),
        owns: vec![format!("{id}.txt")],
        outcomes: vec![if id == "left" {
            "Left feature"
        } else {
            "Right feature"
        }
        .into()],
    }
}
fn git(root: &std::path::Path, args: &[&str]) -> String {
    let result = cadre_process::command("git")
        .args(args)
        .current_dir(crate::coordinator::strip_verbatim_path(root))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().into()
}
pub(crate) struct Harness {
    _dir: tempfile::TempDir,
    pub(crate) root: PathBuf,
    pub(crate) router: Router,
    script: Arc<Scripted>,
    wire: Arc<Wire>,
}

#[cfg(any(target_os = "macos", windows))]
#[allow(dead_code)]
pub(crate) async fn funding_workers() -> (Harness, Uuid, Vec<(String, PathBuf)>) {
    let h = Harness::new();
    h.script.keep_workers.store(true, Ordering::SeqCst);
    let started = h.start_with_landing(false).await;
    h.approve(started.id).await;
    let record = h
        .wait(started.id, |record| {
            record
                .tasks
                .iter()
                .filter(|task| {
                    matches!(task.role, TaskRole::Worker | TaskRole::Repair)
                        && task.phase == TaskPhase::Running
                        && task.session_id.is_some()
                        && task.thread.is_some()
                })
                .count()
                == 2
        })
        .await;
    let workers = record
        .tasks
        .iter()
        .filter(|task| {
            matches!(task.role, TaskRole::Worker | TaskRole::Repair)
                && task.phase == TaskPhase::Running
        })
        .map(|task| {
            (
                task.session_id.clone().unwrap(),
                task.thread.as_ref().unwrap().worktree.clone(),
            )
        })
        .collect();
    (h, record.id, workers)
}

#[cfg(any(target_os = "macos", windows))]
impl Harness {
    #[allow(dead_code)]
    pub(crate) async fn stop_funding(&self, id: Uuid) {
        self.answer("run.stop", json!({"id":id,"revision":0}))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn native_report_joins_real_journal_check_and_guarded_landing_without_dispatching_again() {
    let h = Harness::new();
    let started = h.start().await;
    h.approve(started.id).await;
    let closed = h
        .wait(started.id, |record| record.phase == Phase::Closed)
        .await;
    h.retired(started.id).await;
    let launches = h.script.starts.lock().unwrap().len();
    let report = h
        .answer("run.report", json!({"id": started.id}))
        .await
        .unwrap();
    assert_eq!(report["source"], "native-execution");
    assert_eq!(report["custody"]["outcome"], "checked-and-landed");
    assert_eq!(report["record"]["landed"], closed.landed.unwrap());
    assert_eq!(report["landingReceiptMatches"], true);
    assert_eq!(report["requiredPartsIntegrated"], true);
    assert_eq!(report["custody"]["spendableMs"], 0);
    assert!(report["versions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["configuredChecksPassed"] == true));
    assert_eq!(h.script.starts.lock().unwrap().len(), launches);
    assert_eq!(h.router.writes("run.report"), Some(false));
}
impl Harness {
    async fn seed(&self) -> (Record, Arc<Services>, build_runs::Run) {
        let services = self.router.services().unwrap();
        let mut record = crate::build_execution::tests::record(&self.root);
        record.runtime = self.router.0.runtime;
        record.repository = coordinator::git::repository(&self.root).await.unwrap();
        record.origin_head = git(&self.root, &["rev-parse", "HEAD"]);
        record.phase = Phase::Preparing;
        record.plan = None;
        record.plan_accepted = false;
        let run = services
            .journal
            .reserve(build_runs::Admission {
                purpose: build_runs::Purpose::Build,
                operation_id: record.id,
                owner: record.owner.clone(),
                conversation_session_id: record.conversation.clone(),
                project_root: record.root.canonical.to_string_lossy().into_owned(),
                snapshot_sha256: "ab".repeat(32),
                limits: build_runs::Limits {
                    working_ms: record.request.total_ms,
                    wrap_ms: record.request.wrap_ms,
                    parallel_workers: record.request.parallel_workers,
                },
            })
            .unwrap();
        services.store.save(&record, None).unwrap();
        (record, services, run)
    }
    fn fresh_router(&self) -> Router {
        let project = self.root.to_string_lossy().to_string();
        let sources = FsRootSources::new()
            .projects(move || vec![RootSource::new("project", project.clone())])
            .build();
        let manager = self.router.0.manager.clone();
        let auth = StudioAuthorizer::new(
            Arc::new(crate::asset_studio::ManagerSessions(manager.clone())),
            Arc::new(FsAuthorizer::new(sources, Arc::new(|_| Some(Role::Owner)))),
        );
        let router = Router::new(auth, manager, self.router.0.authority.clone());
        router.set_enabled(true);
        router
    }
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "user.name", "Build Test"]);
        git(&root, &["config", "user.email", "build@example.test"]);
        std::fs::write(root.join("base.txt"), "base\n").unwrap();
        git(&root, &["add", "base.txt"]);
        git(
            &root,
            &[
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
                "commit",
                "-m",
                "base",
            ],
        );
        let manager =
            cadre_daemon::SessionManager::new(Deps::new(Arc::new(AdapterRegistry::new())));
        let project = root.to_string_lossy().to_string();
        let sources = FsRootSources::new()
            .projects(move || vec![RootSource::new("project", project.clone())])
            .build();
        let auth = StudioAuthorizer::new(
            Arc::new(crate::asset_studio::ManagerSessions(manager.clone().into())),
            Arc::new(FsAuthorizer::new(sources, Arc::new(|_| Some(Role::Owner)))),
        );
        let router = Router::new(auth, manager, dir.path().join("config"));
        router.set_enabled(true);
        let initial = router.services().unwrap();
        let script = Arc::new(Scripted::default());
        let services = Arc::new(Services {
            store: initial.store.clone(),
            journal: initial.journal.clone(),
            coordinator: initial.coordinator.clone(),
            native: script.clone(),
        });
        *router.0.services.lock().unwrap() = Some(services);
        Self {
            _dir: dir,
            root,
            router,
            script,
            wire: Arc::new(Wire {
                identity: CallerIdentity {
                    user_id: "owner".into(),
                    name: "Build Owner".into(),
                },
            }),
        }
    }
    async fn answer(&self, method: &str, params: Value) -> StudioResult<Value> {
        self.router
            .answer(
                &PluginCall {
                    r#type: "plugin.call".into(),
                    request_id: Some(Uuid::new_v4().to_string()),
                    plugin_id: PLUGIN_ID.into(),
                    contribution_id: "cadre.game-build.execution-editor".into(),
                    instance_id: Some("test".into()),
                    context: PluginContextRef {
                        machine_id: "machine".into(),
                        session_id: None,
                        workspace_path: Some(self.root.to_string_lossy().into()),
                    },
                    method: method.into(),
                    params: Some(params),
                },
                self.wire.clone(),
                self.router.generation(),
            )
            .await
    }
    async fn start(&self) -> Record {
        self.start_with_landing(true).await
    }
    async fn start_with_landing(&self, automatic: bool) -> Record {
        #[cfg(unix)]
        let (program, args): (&str, &[&str]) = ("/usr/bin/true", &[]);
        #[cfg(windows)]
        let (program, args): (&str, &[&str]) = ("cmd", &["/C", "exit", "0"]);
        self.start_with_check_args(automatic, program, args).await
    }
    #[cfg(unix)]
    async fn start_with_check(&self, automatic: bool, program: &str) -> Record {
        self.start_with_check_args(automatic, program, &[]).await
    }
    async fn start_with_check_args(&self, automatic: bool, program: &str, args: &[&str]) -> Record {
        serde_json::from_value(self.answer("run.start",json!({"operationId":Uuid::new_v4(),"title":"Build two required features","prompt":"Implement both required features","vendor":"codex","model":null,"totalMs":60_000,"wrapMs":10_000,"parallelWorkers":2,"mode":"goal","automaticLanding":automatic,"checks":[{"id":"smoke","title":"Explicit owner check","program":program,"args":args,"timeoutMs":1000}]})).await.unwrap()).unwrap()
    }
    async fn wait(&self, id: Uuid, predicate: impl Fn(&Record) -> bool) -> Record {
        let services = self.router.services().unwrap();
        // Real Git and journal I/O compete with the other daemon tests on hosted runners.
        let deadline = std::time::Duration::from_secs(45);
        tokio::time::timeout(deadline, async {
            loop {
                let record = services.store.read(id).unwrap();
                if predicate(&record) {
                    return record;
                }
                assert_ne!(
                    record.phase,
                    Phase::RecoveryRequired,
                    "{}; events={:?}; custody={:?}",
                    record.message,
                    record.events,
                    self.router.custody(&services, &record)
                );
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            let record = services.store.read(id).unwrap_or_else(|error| {
                panic!("build {id} timed out after {deadline:?}; reading its record failed: {error}")
            });
            let recent_events = &record.events[record.events.len().saturating_sub(8)..];
            panic!(
                "build {id} timed out after {deadline:?}; phase={:?}, worked_ms={}, message={}, recent_events={recent_events:?}",
                record.phase, record.worked_ms, record.message,
            );
        })
    }
    async fn retired(&self, id: Uuid) -> Arc<Services> {
        let services = self.router.services().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while self.router.0.actors.lock().unwrap().contains_key(&id)
                || Arc::strong_count(&services) > 2
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        services
    }
    async fn approve(&self, id: Uuid) -> Record {
        let record = self
            .wait(id, |record| record.phase == Phase::AwaitingPlan)
            .await;
        serde_json::from_value(
            self.answer("run.approve", json!({"id":id,"revision":record.revision}))
                .await
                .unwrap(),
        )
        .unwrap()
    }
}
#[tokio::test]
async fn wrap_with_failed_checks_cleanly_pauses_without_replaying_or_spinning() {
    let h = Harness::new();
    #[cfg(unix)]
    let record = h.start_with_check(false, "/usr/bin/false").await;
    #[cfg(windows)]
    let record = h
        .start_with_check_args(false, "cmd", &["/C", "exit", "1"])
        .await;
    h.approve(record.id).await;
    let waiting = h
        .wait(record.id, |record| {
            record.phase == Phase::Waiting && !record.evidence.is_empty()
        })
        .await;
    h.answer(
        "run.wrap",
        json!({"id":waiting.id,"revision":waiting.revision}),
    )
    .await
    .unwrap();
    let paused = h
        .wait(record.id, |record| record.phase == Phase::Paused)
        .await;
    assert_eq!(paused.evidence.len(), waiting.evidence.len());
    assert!(paused.evidence.iter().all(|evidence| !evidence.passed()));
    assert!(paused.landed.is_none());
    let services = h.router.services().unwrap();
    let custody = h.router.custody(&services, &paused).unwrap();
    assert_eq!(custody.phase, build_runs::Phase::Paused);
    assert!(custody.spendable_ms() > 0);
}

#[tokio::test]
async fn accepted_stop_is_owned_on_both_sides_of_scheduler_retirement() {
    for late_phase in [None, Some(Phase::Stopping), Some(Phase::ReadyToLand)] {
        let stop_before_retirement = late_phase.is_some();
        let h = Harness::new();
        let (record, services, _) = h.seed().await;
        let cancel = Arc::new(AtomicBool::new(false));
        h.router
            .0
            .actors
            .lock()
            .unwrap()
            .insert(record.id, cancel.clone());
        if !stop_before_retirement {
            assert!(!h.router.retire_actor(&services, record.id).await);
        }
        h.answer(
            "run.stop",
            json!({"id":record.id,"revision":record.revision}),
        )
        .await
        .unwrap();
        if stop_before_retirement {
            h.router
                .mutate(&services, record.id, |record| {
                    record.phase = late_phase.unwrap();
                    record.event("Simulated scheduler publication racing accepted Stop")
                })
                .await
                .unwrap();
            // A drive turn has returned while Stop observed its still-owned slot. Retirement
            // must retain that slot and run settlement rather than leave durable Stopping.
            assert!(h.router.retire_actor(&services, record.id).await);
            assert!(h.router.0.actors.lock().unwrap().contains_key(&record.id));
            h.router
                .drive(
                    &services,
                    record.id,
                    h.wire.clone(),
                    h.router.generation(),
                    cancel,
                )
                .await
                .unwrap();
            assert!(!h.router.retire_actor(&services, record.id).await);
        }
        let paused = h
            .wait(record.id, |record| record.phase == Phase::Paused)
            .await;
        assert_eq!(
            h.router.custody(&services, &paused).unwrap().phase,
            build_runs::Phase::Paused
        );
    }
}

#[tokio::test]
async fn cancellation_during_check_preflight_prevents_even_a_spawn_attempt() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-b", "main"]);
    git(
        dir.path(),
        &[
            "-c",
            "user.name=Build Test",
            "-c",
            "user.email=build@example.test",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "--allow-empty",
            "-m",
            "empty",
        ],
    );
    let commit = git(dir.path(), &["rev-parse", "HEAD"]);
    let barrier = coordinator::git::test_barriers::Barrier::install(dir.path(), 1);
    let check = Check {
        id: "never-spawn".into(),
        title: "Explicit nonexistent executable".into(),
        program: dir
            .path()
            .join("does-not-exist")
            .to_string_lossy()
            .into_owned(),
        args: vec![],
        timeout_ms: 1000,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let observed = cancel.clone();
    let root = dir.path().to_owned();
    let pending = tokio::spawn(async move {
        crate::build_execution::checks::run(
            &root,
            &commit,
            &check,
            std::time::Duration::from_secs(5),
            observed,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), barrier.reached())
        .await
        .unwrap();
    cancel.store(true, Ordering::SeqCst);
    barrier.release();
    // A spawn attempt would return the missing-executable error, even if killed immediately.
    assert_eq!(
        pending.await.unwrap().unwrap_err(),
        crate::build_execution::checks::STOPPED
    );
}

#[tokio::test]
async fn stop_before_first_native_dispatch_cleanly_pauses_the_reserved_build() {
    let h = Harness::new();
    let (record, services, _) = h.seed().await;
    h.answer(
        "run.stop",
        json!({"id":record.id,"revision":record.revision}),
    )
    .await
    .unwrap();
    let paused = h
        .wait(record.id, |record| record.phase == Phase::Paused)
        .await;
    assert!(paused.tasks.is_empty());
    assert_eq!(
        h.router.custody(&services, &paused).unwrap().phase,
        build_runs::Phase::Paused
    );
    assert!(h.script.starts.lock().unwrap().is_empty());
    h.answer(
        "run.resume",
        json!({"id":paused.id,"revision":paused.revision}),
    )
    .await
    .unwrap();
    let planned = h
        .wait(paused.id, |record| record.phase == Phase::AwaitingPlan)
        .await;
    assert!(!planned.plan_accepted);
    h.answer(
        "run.stop",
        json!({"id":planned.id,"revision":planned.revision}),
    )
    .await
    .unwrap();
    h.wait(paused.id, |record| record.phase == Phase::Paused)
        .await;
}

#[tokio::test]
async fn wrap_cannot_supersede_a_stop_that_is_waiting_for_settlement() {
    let h = Harness::new();
    let (record, services, _) = h.seed().await;
    let stopping = h
        .router
        .mutate(&services, record.id, |record| {
            record.control = Control::Stop;
            record.phase = Phase::Stopping;
            record.event("Stop accepted before actor settlement")
        })
        .await
        .unwrap();
    assert!(h
        .answer(
            "run.wrap",
            json!({"id":stopping.id,"revision":stopping.revision})
        )
        .await
        .is_err());
    assert_eq!(
        services.store.read(stopping.id).unwrap().control,
        Control::Stop
    );
}

#[tokio::test]
async fn abandonment_inspects_git_before_releasing_custody_and_reconciles_a_closed_journal() {
    for already_closed in [false, true] {
        let h = Harness::new();
        let (record, services, run) = h.seed().await;
        let held = services
            .journal
            .change(run.fence(), build_runs::Change::Hold { active_ms: 0 })
            .unwrap();
        let record = h
            .router
            .mutate(&services, record.id, |record| {
                record.phase = Phase::RecoveryRequired;
                record.intent = Some(Intent {
                    id: Uuid::new_v4(),
                    kind: IntentKind::Land,
                    before: record.origin_head.clone(),
                    source: record.origin_head.clone(),
                    branch: record.origin_branch.clone(),
                    task_id: None,
                    check_id: None,
                });
                record.event("Interrupted landing retained for explicit reconciliation")
            })
            .await
            .unwrap();
        let params = json!({"id":record.id,"revision":record.revision,"confirmation":"I stopped every worker process for this project"});
        if already_closed {
            services
                .journal
                .abandon_interrupted_build(held.fence(), held.runtime_owner, vec![])
                .unwrap();
        } else {
            git(&h.root, &["checkout", "--detach", &record.origin_head]);
            assert!(h.answer("run.abandon", params.clone()).await.is_err());
            assert_eq!(
                h.router.custody(&services, &record).unwrap().phase,
                build_runs::Phase::RecoveryRequired
            );
            git(&h.root, &["symbolic-ref", "HEAD", &record.origin_branch]);
        }
        let abandoned: Record =
            serde_json::from_value(h.answer("run.abandon", params).await.unwrap()).unwrap();
        assert_eq!(abandoned.phase, Phase::Closed);
        assert_eq!(abandoned.worked_ms, abandoned.request.total_ms);
        assert_eq!(
            h.router.custody(&services, &abandoned).unwrap().outcome,
            Some(build_runs::Outcome::Abandoned)
        );
    }
}

#[tokio::test]
async fn restarted_conflict_requires_abandonment_until_custody_was_cleanly_paused() {
    for clean in [false, true] {
        let h = Harness::new();
        let (record, services, run) = h.seed().await;
        let run = services
            .journal
            .change(
                run.fence(),
                build_runs::Change::RecordSession {
                    session_id: "lead-before-restart".into(),
                    role: build_runs::SessionRole::Lead {},
                },
            )
            .unwrap();
        let run = services
            .journal
            .change(run.fence(), build_runs::Change::Activate)
            .unwrap();
        if clean {
            services
                .journal
                .change(run.fence(), build_runs::Change::Pause { active_ms: 1 })
                .unwrap();
        }
        h.router
            .mutate(&services, record.id, |record| {
                record.phase = Phase::Conflict;
                record.event("Conflict persisted before or after settlement")
            })
            .await
            .unwrap();
        drop(services);
        *h.router.0.services.lock().unwrap() = None;
        let restarted = h.fresh_router();
        let services = restarted.services().unwrap();
        let recovered = services.store.read(record.id).unwrap();
        assert_eq!(
            recovered.phase,
            if clean {
                Phase::Conflict
            } else {
                Phase::RecoveryRequired
            }
        );
    }
}

#[tokio::test]
async fn real_git_and_argv_checks_require_owner_plan_acceptance_and_exact_bundle_before_landing() {
    let h = Harness::new();
    let original = git(&h.root, &["rev-parse", "HEAD"]);
    let record = h.start().await;
    h.wait(record.id, |record| record.phase == Phase::AwaitingPlan)
        .await;
    assert!(h
        .script
        .starts
        .lock()
        .unwrap()
        .iter()
        .all(|(_, role)| *role == TaskRole::Lead));
    assert!(!h.root.join("left.txt").exists());
    h.approve(record.id).await;
    let closed = h
        .wait(record.id, |record| record.phase == Phase::Closed)
        .await;
    assert_ne!(closed.landed.as_deref(), Some(original.as_str()));
    let landed = closed.landed.as_ref().unwrap();
    assert!(closed.exact_checks_passed(landed));
    assert_eq!(git(&h.root, &["rev-parse", "HEAD"]), *landed);
    assert!(h.root.join("left.txt").exists() && h.root.join("right.txt").exists());
    assert!(h.script.peak.load(Ordering::SeqCst) <= 2);
    assert_eq!(h.script.peak.load(Ordering::SeqCst), 2);
    let journal = h.router.services().unwrap().journal.list().unwrap();
    assert_eq!(
        journal[0].outcome,
        Some(build_runs::Outcome::CheckedAndLanded)
    );
    assert_eq!(journal[0].sessions.len(), 4);
    assert!(journal[0]
        .sessions
        .values()
        .any(|role| matches!(role, build_runs::SessionRole::LeadTurn { .. })));
    let services = h.retired(closed.id).await;
    h.router.mutate(&services, closed.id, |record| {
        record.phase=Phase::ReadyToLand;
        record.landed=None;
        record.intent=Some(Intent { id:Uuid::new_v4(), kind:IntentKind::Land, before:record.origin_head.clone(), source:landed.clone(), branch:record.origin_branch.clone(), task_id:None, check_id:None });
        if let Some(landing) = record.integration.as_mut().and_then(|thread| thread.landing.as_mut()) { landing.applied=false; }
        record.event("Simulated crash after durable journal close but before execution receipt publication")
    }).await.unwrap();
    drop(services);
    *h.router.0.services.lock().unwrap() = None;
    let restarted = h.fresh_router();
    let observed = restarted.services().unwrap().store.read(closed.id).unwrap();
    assert_eq!(observed.phase, Phase::Closed);
    assert_eq!(observed.landed.as_ref(), Some(landed));
    assert!(observed.intent.is_none());
}
#[tokio::test]
async fn owner_approval_racing_clock_publication_resamples_before_worker_admission() {
    let h = Harness::new();
    h.script.keep_workers.store(true, Ordering::SeqCst);
    let reached = Arc::new(tokio::sync::Notify::new());
    let released = Arc::new(tokio::sync::Notify::new());
    *h.router.0.clock_boundary.lock().unwrap() =
        Some((Phase::AwaitingPlan, reached.clone(), released.clone()));
    let record = h.start().await;
    tokio::time::timeout(std::time::Duration::from_secs(10), reached.notified())
        .await
        .unwrap();
    h.approve(record.id).await;
    released.notify_one();
    let running = h
        .wait(record.id, |record| record.active_workers() == 2)
        .await;
    h.answer(
        "run.stop",
        json!({"id":running.id,"revision":running.revision}),
    )
    .await
    .unwrap();
    h.wait(record.id, |record| record.phase == Phase::Paused)
        .await;
}
#[tokio::test]
async fn manual_landing_rechecks_stop_and_elapsed_budget_after_a_blocked_preview() {
    for (case, status_call) in [
        ("stop", 1),
        ("ceiling", 1),
        ("branch", 1),
        ("stop", 3),
        ("ceiling", 3),
    ] {
        let h = Harness::new();
        let record = h.start_with_landing(false).await;
        h.approve(record.id).await;
        let ready = h
            .wait(record.id, |record| record.phase == Phase::ReadyToLand)
            .await;
        let services = h.router.services().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while h.router.0.actors.lock().unwrap().contains_key(&ready.id) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let ready = services.store.read(ready.id).unwrap();
        // Block the actual awaited status call without enabling disabled Git hooks.
        let barrier = coordinator::git::test_barriers::Barrier::install(&h.root, status_call);
        if case == "ceiling" {
            *h.router.0.landing_clock.lock().unwrap() = Some(std::time::Duration::ZERO);
            let run = h.router.custody(&services, &ready).unwrap();
            let run = services
                .journal
                .change(run.fence(), build_runs::Change::Resume)
                .unwrap();
            services
                .journal
                .change(
                    run.fence(),
                    build_runs::Change::Wait {
                        active_ms: run.spendable_ms() - 1000,
                        reason: build_runs::WaitReason::OwnerDecision,
                    },
                )
                .unwrap();
        }
        let router = h.router.clone();
        let wire = h.wire.clone();
        let copied = services.clone();
        let original = ready.clone();
        let mut pending = tokio::spawn(async move {
            router
                .control(
                    &copied,
                    original.clone(),
                    original.revision,
                    "run.land",
                    &json!({}),
                    wire,
                    router.generation(),
                )
                .await
        });
        tokio::select! {
            result = &mut pending => {
                panic!("{case}: landing returned before Git status {status_call}: {result:?}");
            }
            result = tokio::time::timeout(std::time::Duration::from_secs(20), barrier.reached()) => {
                assert!(result.is_ok(), "{case}: Git status {status_call} was not reached");
            }
        }
        assert!(services.store.read(ready.id).unwrap().intent.is_some());
        if case == "stop" {
            h.answer("run.stop", json!({"id":ready.id,"revision":ready.revision}))
                .await
                .unwrap();
            h.wait(ready.id, |record| record.phase == Phase::Stopping)
                .await;
        } else if case == "ceiling" {
            *h.router.0.landing_clock.lock().unwrap() =
                Some(std::time::Duration::from_millis(1100));
        } else {
            git(
                &h.root,
                &["update-ref", "refs/heads/other", &ready.origin_head],
            );
            git(&h.root, &["symbolic-ref", "HEAD", "refs/heads/other"]);
        }
        barrier.release();
        let error = pending.await.unwrap().unwrap_err();
        assert!(
            error.contains(if case == "branch" {
                "original accepted landing"
            } else {
                "Stop/ceiling"
            }),
            "{error}"
        );
        assert_eq!(git(&h.root, &["rev-parse", "HEAD"]), ready.origin_head);
        assert!(services.store.read(ready.id).unwrap().landed.is_none());
    }
}
#[tokio::test]
async fn approval_shutdown_is_charged_and_wrap_accepts_a_clock_staled_revision() {
    let h = Harness::new();
    h.script.keep_workers.store(true, Ordering::SeqCst);
    let record = h.start().await;
    h.approve(record.id).await;
    let running = h
        .wait(record.id, |record| {
            record
                .tasks
                .iter()
                .filter(|task| {
                    task.role == TaskRole::Worker
                        && task.phase == TaskPhase::Running
                        && task.input_accepted
                })
                .count()
                == 2
        })
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    h.answer(
        "run.wrap",
        json!({"id":running.id,"revision":running.revision}),
    )
    .await
    .unwrap();
    // A second run isolates approval shutdown from wrapping's different completion lane.
    h.answer(
        "run.stop",
        json!({"id":running.id,"revision":running.revision}),
    )
    .await
    .unwrap();
    h.wait(running.id, |record| record.phase == Phase::Paused)
        .await;
    let h = Harness::new();
    h.script.keep_workers.store(true, Ordering::SeqCst);
    h.script.stop_delay_ms.store(250, Ordering::SeqCst);
    let record = h.start().await;
    h.approve(record.id).await;
    let running = h
        .wait(record.id, |record| {
            record
                .tasks
                .iter()
                .filter(|task| {
                    task.role == TaskRole::Worker
                        && task.phase == TaskPhase::Running
                        && task.input_accepted
                })
                .count()
                == 2
        })
        .await;
    for task in running
        .tasks
        .iter()
        .filter(|task| task.role == TaskRole::Worker)
    {
        h.script
            .states
            .lock()
            .unwrap()
            .insert(task.session_id.clone().unwrap(), Activity::Approval);
    }
    let services = h.router.services().unwrap();
    let before = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let run = h.router.custody(&services, &running).unwrap();
            if run.phase == build_runs::Phase::Waiting {
                break run.clock.worked_ms;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    h.answer(
        "run.stop",
        json!({"id":running.id,"revision":running.revision}),
    )
    .await
    .unwrap();
    let paused = h
        .wait(running.id, |record| record.phase == Phase::Paused)
        .await;
    assert!(
        paused.worked_ms >= before + 500,
        "shutdown after approval wait restored spendable time: before={before}, after={}",
        paused.worked_ms
    );
}
#[tokio::test]
async fn scope_escape_holds_committed_worker_work_and_never_lands_or_releases_custody() {
    let h = Harness::new();
    h.script.escape.store(true, Ordering::SeqCst);
    let original = git(&h.root, &["rev-parse", "HEAD"]);
    let record = h.start().await;
    h.approve(record.id).await;
    let services = h.router.services().unwrap();
    let held = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let record = services.store.read(record.id).unwrap();
            if record.phase == Phase::RecoveryRequired {
                return record;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(held.message.contains("outside"));
    assert_eq!(git(&h.root, &["rev-parse", "HEAD"]), original);
    assert!(held.landed.is_none());
    assert!(held
        .tasks
        .iter()
        .filter_map(|task| task.thread.as_ref())
        .any(|thread| thread.worktree.join("outside.txt").exists()));
    assert_ne!(
        services.journal.list().unwrap()[0].phase,
        build_runs::Phase::Closed
    );
}
#[tokio::test]
async fn stop_settles_before_clean_pause_and_resume_uses_a_fresh_lead_receipt() {
    let h = Harness::new();
    h.script.keep_workers.store(true, Ordering::SeqCst);
    let record = h.start().await;
    h.approve(record.id).await;
    let active = h
        .wait(record.id, |record| record.active_workers() > 0)
        .await;
    h.answer("run.stop", json!({"id":active.id,"revision":1}))
        .await
        .unwrap();
    let paused = h
        .wait(record.id, |record| record.phase == Phase::Paused)
        .await;
    assert!(h.script.states.lock().unwrap().is_empty());
    assert!(paused.landed.is_none());
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while h.router.0.actors.lock().unwrap().contains_key(&record.id) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let prior = h.script.starts.lock().unwrap().clone();
    h.script.keep_workers.store(false, Ordering::SeqCst);
    h.answer(
        "run.resume",
        json!({"id":paused.id,"revision":paused.revision}),
    )
    .await
    .unwrap();
    let closed = h
        .wait(record.id, |record| record.phase == Phase::Closed)
        .await;
    assert!(closed.landed.is_some());
    let starts = h.script.starts.lock().unwrap();
    assert_eq!(
        starts
            .iter()
            .filter(|(_, role)| matches!(role, TaskRole::Lead | TaskRole::Review))
            .count(),
        3
    );
    for (id, _) in &prior {
        assert_eq!(starts.iter().filter(|(next, _)| next == id).count(), 1);
    }
}

#[tokio::test]
async fn real_session_manager_attributes_exact_input_and_never_replays_a_native_identity() {
    use crate::build_execution::native::ManagerNative;
    use cadre_daemon::testing::{FakeAdapter, FakeAdapterOptions};
    use cadre_protocol::generated::Vendor;
    let h = Harness::new();
    let adapter = FakeAdapter::new(FakeAdapterOptions {
        id: "codex-app-server".into(),
        vendor: Some(Vendor::Codex),
        keep_open: true,
        ..Default::default()
    });
    let mut registry = AdapterRegistry::new();
    registry.register(adapter.clone());
    let manager = cadre_daemon::SessionManager::new(Deps::new(Arc::new(registry)));
    let events = Arc::new(Mutex::new(vec![]));
    let observed = events.clone();
    let _unsubscribe = manager.on_event(move |event| observed.lock().unwrap().push(event));
    let native = ManagerNative::new(manager);
    let services = h.router.services().unwrap();
    let record = super::super::tests::record(&h.root);
    let thread = services
        .coordinator
        .create(
            &h.root,
            crate::coordinator::Create {
                operation_id: Uuid::new_v4(),
                title: "Native attribution".into(),
                vendor: "codex".into(),
                model: None,
                prompt: "fixture".into(),
            },
        )
        .await
        .unwrap();
    let task = Task {
        id: thread.operation_id,
        role: TaskRole::Lead,
        instruction: "Attributable accepted input".into(),
        review_base: None,
        part: None,
        thread: Some(thread),
        session_id: Some(Uuid::new_v4().to_string()),
        phase: TaskPhase::Dispatching,
        input_accepted: false,
        error: None,
    };
    let admit: crate::build_execution::native::Admission =
        Arc::new(|| Box::pin(async { Ok(true) }));
    assert!(native
        .launch(
            &record,
            &task,
            &task.instruction,
            h.wire.clone(),
            Arc::new(AtomicBool::new(false)),
            admit.clone()
        )
        .await
        .unwrap());
    assert_eq!(adapter.live_agents().now, 1);
    assert_eq!(
        adapter.last_session().unwrap().sent(),
        std::slice::from_ref(&task.instruction)
    );
    assert!(events.lock().unwrap().iter().any(|event|matches!(event,DaemonEvent::SessionEvent(event) if event.event.data.as_ref().is_some_and(|data|data["pluginOrigin"]["pluginId"]==PLUGIN_ID))));
    assert!(native
        .launch(
            &record,
            &task,
            &task.instruction,
            h.wire.clone(),
            Arc::new(AtomicBool::new(false)),
            admit
        )
        .await
        .is_err());
    assert_eq!(adapter.last_session().unwrap().sent().len(), 1);
    native
        .stop(task.session_id.as_ref().unwrap())
        .await
        .unwrap();
    assert_eq!(adapter.live_agents().now, 0);
}

#[tokio::test]
async fn native_rechecks_admission_after_spawn_and_settles_before_refusing_input() {
    use crate::build_execution::native::ManagerNative;
    use cadre_daemon::testing::{FakeAdapter, FakeAdapterOptions};
    use cadre_protocol::generated::Vendor;
    for authorization_error in [false, true] {
        let h = Harness::new();
        let adapter = FakeAdapter::new(FakeAdapterOptions {
            id: "codex-app-server".into(),
            vendor: Some(Vendor::Codex),
            keep_open: true,
            ..Default::default()
        });
        let mut registry = AdapterRegistry::new();
        registry.register(adapter.clone());
        let native = ManagerNative::new(cadre_daemon::SessionManager::new(Deps::new(Arc::new(
            registry,
        ))));
        let services = h.router.services().unwrap();
        let record = super::super::tests::record(&h.root);
        let thread = services
            .coordinator
            .create(
                &h.root,
                crate::coordinator::Create {
                    operation_id: Uuid::new_v4(),
                    title: "Admission cutoff".into(),
                    vendor: "codex".into(),
                    model: None,
                    prompt: "fixture".into(),
                },
            )
            .await
            .unwrap();
        let task = Task {
            id: thread.operation_id,
            role: TaskRole::Lead,
            instruction: "Must never be sent".into(),
            review_base: None,
            part: None,
            thread: Some(thread),
            session_id: Some(Uuid::new_v4().to_string()),
            phase: TaskPhase::Dispatching,
            input_accepted: false,
            error: None,
        };
        let gates = Arc::new(AtomicUsize::new(0));
        let observed = gates.clone();
        let admit: crate::build_execution::native::Admission = Arc::new(move || {
            let first = observed.fetch_add(1, Ordering::SeqCst) == 0;
            Box::pin(async move {
                if first {
                    Ok(true)
                } else if authorization_error {
                    Err("Owner access revoked during spawn".into())
                } else {
                    Ok(false)
                }
            })
        });
        let result = native
            .launch(
                &record,
                &task,
                &task.instruction,
                h.wire.clone(),
                Arc::new(AtomicBool::new(false)),
                admit,
            )
            .await;
        if authorization_error {
            assert!(result.unwrap_err().contains("revoked"));
        } else {
            assert!(!result.unwrap());
        }
        assert_eq!(gates.load(Ordering::SeqCst), 2);
        assert!(adapter.last_session().unwrap().sent().is_empty());
        assert_eq!(adapter.live_agents().now, 0);
        assert_eq!(adapter.last_session().unwrap().stops(), 1);
    }
}

#[tokio::test]
async fn model_facing_service_cannot_accept_execution_or_change_owner_decisions() {
    let h = Harness::new();
    let result = h
        .router
        .answer(
            &PluginCall {
                r#type: "plugin.call".into(),
                request_id: Some(Uuid::new_v4().to_string()),
                plugin_id: PLUGIN_ID.into(),
                contribution_id: "cadre.game-build.execution-service".into(),
                instance_id: None,
                context: PluginContextRef {
                    machine_id: "machine".into(),
                    session_id: None,
                    workspace_path: Some(h.root.to_string_lossy().into()),
                },
                method: "run.start".into(),
                params: Some(json!({})),
            },
            h.wire.clone(),
            h.router.generation(),
        )
        .await
        .unwrap_err();
    assert!(result.message.contains("owner's interface"));
    assert!(h
        .router
        .services()
        .unwrap()
        .store
        .list()
        .unwrap()
        .is_empty());
    assert!(h
        .router
        .services()
        .unwrap()
        .journal
        .list()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn uncertain_stop_cannot_publish_a_clean_pause_or_reuse_remaining_budget() {
    let h = Harness::new();
    h.script.keep_workers.store(true, Ordering::SeqCst);
    let record = h.start().await;
    h.approve(record.id).await;
    let active = h
        .wait(record.id, |record| {
            record.tasks.iter().any(|task| {
                matches!(task.role, TaskRole::Worker | TaskRole::Repair)
                    && task.phase == TaskPhase::Running
                    && task.input_accepted
            })
        })
        .await;
    h.script.stop_error.store(true, Ordering::SeqCst);
    h.answer(
        "run.stop",
        json!({"id":active.id,"revision":active.revision}),
    )
    .await
    .unwrap();
    let services = h.router.services().unwrap();
    let held = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let current = services.store.read(record.id).unwrap();
            if current.phase == Phase::RecoveryRequired {
                break current;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(held.message.contains("uncertain"));
    let run = &services.journal.list().unwrap()[0];
    assert_eq!(run.phase, build_runs::Phase::RecoveryRequired);
    assert_eq!(run.spendable_ms(), 0);
    assert_eq!(held.worked_ms, run.clock.worked_ms);
    assert!(h
        .answer("run.resume", json!({"id":held.id,"revision":held.revision}))
        .await
        .is_err());
    h.script.stop_error.store(false, Ordering::SeqCst);
    h.script.states.lock().unwrap().clear(); // Explicit synthetic cleanup; no real process exists.
}

#[tokio::test]
async fn known_merge_conflict_requires_explicit_exact_parent_seam_checked_repair_before_resume() {
    let h = Harness::new();
    let run = h.start().await;
    h.approve(run.id).await;
    let active = h.wait(run.id, |record| record.active_workers() > 0).await;
    let integration = &active.integration.as_ref().unwrap().worktree;
    // A competing integration edit forces a real add/add conflict; the product never asks a
    // native writer to modify this lane. This injects an adversarial Git state deliberately.
    std::fs::write(integration.join("left.txt"), "competing integration\n").unwrap();
    git(integration, &["add", "left.txt"]);
    git(
        integration,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-m",
            "competing integration",
        ],
    );
    h.wait(run.id, |record| record.phase == Phase::Conflict)
        .await;
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while h.router.0.actors.lock().unwrap().contains_key(&run.id) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let services = h.router.services().unwrap();
    // Reconstruct the durable result of accepting Stop while the merge was running and then
    // publishing its real conflict. Clean settlement must keep the owner resolution route.
    h.router
        .mutate(&services, run.id, |record| {
            record.control = Control::Stop;
            record.event("Simulated accepted Stop racing actual merge-conflict publication")
        })
        .await
        .unwrap();
    h.router
        .drive(
            &services,
            run.id,
            h.wire.clone(),
            h.router.generation(),
            Arc::new(AtomicBool::new(true)),
        )
        .await
        .unwrap();
    assert!(!h.router.retire_actor(&services, run.id).await);
    let conflict = services.store.read(run.id).unwrap();
    assert!(h.script.states.lock().unwrap().is_empty());
    assert_eq!(
        services.journal.list().unwrap()[0].phase,
        build_runs::Phase::Paused
    );
    assert_eq!(conflict.phase, Phase::Conflict);
    assert!(conflict.landed.is_none());
    assert!(h
        .answer(
            "run.resume",
            json!({"id":run.id,"revision":conflict.revision})
        )
        .await
        .is_err());
    let intent = conflict.intent.as_ref().unwrap();
    assert_eq!(
        git(integration, &["rev-parse", "MERGE_HEAD"]),
        intent.source
    );
    assert!(h
        .answer(
            "run.resolve",
            json!({"id":run.id,"revision":conflict.revision})
        )
        .await
        .is_err());
    std::fs::write(integration.join("left.txt"), "resolved implementation\n").unwrap();
    std::fs::write(
        integration.join("base.txt"),
        "outside original worker ownership\n",
    )
    .unwrap();
    git(integration, &["add", "--all"]);
    git(
        integration,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-m",
            "manual merge resolution",
        ],
    );
    let rejected = h
        .answer(
            "run.resolve",
            json!({"id":run.id,"revision":conflict.revision}),
        )
        .await
        .unwrap_err();
    assert!(rejected.message.contains("outside"));
    // Owner removes only the injected outside edit and amends the manual merge. No daemon
    // reset, merge retry, automatic repair, or rewriting of worker history is involved.
    git(
        integration,
        &[
            "restore",
            "--source=HEAD^1",
            "--staged",
            "--worktree",
            "--",
            "base.txt",
        ],
    );
    git(
        integration,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "--amend",
            "--no-edit",
        ],
    );
    let resolved: Record = serde_json::from_value(
        h.answer(
            "run.resolve",
            json!({"id":run.id,"revision":conflict.revision}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(resolved.phase, Phase::Paused);
    assert!(resolved.intent.is_none());
    assert_eq!(resolved.worked_ms, conflict.worked_ms);
    h.answer(
        "run.resume",
        json!({"id":run.id,"revision":resolved.revision}),
    )
    .await
    .unwrap();
    let closed = h.wait(run.id, |record| record.phase == Phase::Closed).await;
    assert!(closed.landed.is_some());
    assert_eq!(
        std::fs::read_to_string(h.root.join("base.txt")).unwrap(),
        "base\n"
    );
    assert!(closed.exact_checks_passed(closed.landed.as_ref().unwrap()));
}

#[tokio::test]
async fn stop_before_plan_acceptance_preserves_owner_decision_after_fresh_lead_resume() {
    let h = Harness::new();
    let run = h.start().await;
    let proposed = h
        .wait(run.id, |record| record.phase == Phase::AwaitingPlan)
        .await;
    h.answer(
        "run.stop",
        json!({"id":run.id,"revision":proposed.revision}),
    )
    .await
    .unwrap();
    let paused = h.wait(run.id, |record| record.phase == Phase::Paused).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while h.router.0.actors.lock().unwrap().contains_key(&run.id) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    h.answer(
        "run.resume",
        json!({"id":run.id,"revision":paused.revision}),
    )
    .await
    .unwrap();
    let proposed = h
        .wait(run.id, |record| record.phase == Phase::AwaitingPlan)
        .await;
    assert!(!proposed.plan_accepted);
    assert!(h
        .script
        .starts
        .lock()
        .unwrap()
        .iter()
        .all(|(_, role)| matches!(role, TaskRole::Lead | TaskRole::Review)));
    h.approve(run.id).await;
    assert!(h
        .wait(run.id, |record| record.phase == Phase::Closed)
        .await
        .landed
        .is_some());
}

#[tokio::test]
async fn resume_integrates_a_retained_completed_worker_before_the_fresh_lead() {
    let h = Harness::new();
    h.script.keep_workers.store(true, Ordering::SeqCst);
    let record = h.start().await;
    h.approve(record.id).await;
    let active = h
        .wait(record.id, |record| record.active_workers() == 2)
        .await;
    let worker = active
        .tasks
        .iter()
        .find(|task| task.role == TaskRole::Worker)
        .unwrap();
    h.script.stop_delay_ms.store(300, Ordering::SeqCst);
    h.script
        .states
        .lock()
        .unwrap()
        .insert(worker.session_id.clone().unwrap(), Activity::Idle);
    h.wait(record.id, |record| {
        record
            .tasks
            .iter()
            .any(|task| task.phase == TaskPhase::Settling)
    })
    .await;
    h.answer(
        "run.stop",
        json!({"id":record.id,"revision":active.revision}),
    )
    .await
    .unwrap();
    let paused = h
        .wait(record.id, |record| record.phase == Phase::Paused)
        .await;
    assert!(paused
        .tasks
        .iter()
        .any(|task| task.role == TaskRole::Worker && task.phase == TaskPhase::Completed));
    drop(h.retired(record.id).await);
    h.script.stop_delay_ms.store(0, Ordering::SeqCst);
    h.script.keep_workers.store(false, Ordering::SeqCst);
    h.answer(
        "run.resume",
        json!({"id":record.id,"revision":paused.revision}),
    )
    .await
    .unwrap();
    let closed = h
        .wait(record.id, |record| record.phase == Phase::Closed)
        .await;
    assert!(closed.landed.is_some());
    assert!(closed
        .tasks
        .iter()
        .any(|task| task.role == TaskRole::Repair && task.phase == TaskPhase::Integrated));
}

#[tokio::test]
async fn wrapped_pause_resume_keeps_wrap_and_never_admits_forbidden_repairs() {
    let h = Harness::new();
    h.script.keep_workers.store(true, Ordering::SeqCst);
    #[cfg(unix)]
    let record = h.start_with_check(false, "/usr/bin/false").await;
    #[cfg(windows)]
    let record = h
        .start_with_check_args(false, "cmd", &["/C", "exit", "1"])
        .await;
    h.approve(record.id).await;
    let active = h
        .wait(record.id, |record| record.active_workers() == 2)
        .await;
    h.answer(
        "run.wrap",
        json!({"id":record.id,"revision":active.revision}),
    )
    .await
    .unwrap();
    let paused = h
        .wait(record.id, |record| record.phase == Phase::Paused)
        .await;
    drop(h.retired(record.id).await);
    let starts = h.script.starts.lock().unwrap().len();
    h.script.keep_workers.store(false, Ordering::SeqCst);
    h.script.keep_reviews.store(true, Ordering::SeqCst);
    let resumed: Record = serde_json::from_value(
        h.answer(
            "run.resume",
            json!({"id":record.id,"revision":paused.revision}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(resumed.control, Control::Wrap);
    let reviewing = h
        .wait(record.id, |record| {
            record
                .tasks
                .iter()
                .any(|task| task.role == TaskRole::Review && task.phase == TaskPhase::Running)
        })
        .await;
    let review = reviewing
        .tasks
        .iter()
        .find(|task| task.role == TaskRole::Review && task.phase == TaskPhase::Running)
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let current = h.router.services().unwrap().store.read(record.id).unwrap();
    assert_eq!(
        current
            .tasks
            .iter()
            .find(|task| task.id == review.id)
            .unwrap()
            .phase,
        TaskPhase::Running,
        "Wrap interrupted its permitted fresh review"
    );
    assert_eq!(h.script.starts.lock().unwrap().len(), starts + 1);
    h.script
        .states
        .lock()
        .unwrap()
        .insert(review.session_id.clone().unwrap(), Activity::Idle);
    let paused = h
        .wait(record.id, |record| record.phase == Phase::Paused)
        .await;
    assert!(!paused.review.as_ref().unwrap().repairs.is_empty());
    assert_eq!(h.script.starts.lock().unwrap().len(), starts + 1);
    let services = h.router.services().unwrap();
    let run = h.router.custody(&services, &paused).unwrap();
    assert!(run.wrap_requested && run.spendable_ms() > 0);
    assert_eq!(run.phase, build_runs::Phase::Paused);
}

#[tokio::test]
async fn wrapped_manual_landing_wait_has_clean_recoverable_paused_custody() {
    let h = Harness::new();
    h.script.keep_workers.store(true, Ordering::SeqCst);
    let record = h.start_with_landing(false).await;
    h.approve(record.id).await;
    let active = h
        .wait(record.id, |record| record.active_workers() == 2)
        .await;
    h.answer(
        "run.wrap",
        json!({"id":record.id,"revision":active.revision}),
    )
    .await
    .unwrap();
    let ready = h
        .wait(record.id, |record| record.phase == Phase::ReadyToLand)
        .await;
    let services = h.retired(record.id).await;
    let run = h.router.custody(&services, &ready).unwrap();
    assert_eq!(run.phase, build_runs::Phase::Paused);
    assert!(!run.clock.uncertain && run.spendable_ms() > 0);
    drop(services);
    *h.router.0.services.lock().unwrap() = None;
    let restarted = h.fresh_router();
    let services = restarted.services().unwrap();
    let interrupted = services.store.read(record.id).unwrap();
    assert_eq!(interrupted.phase, Phase::Paused);
    let recovered = restarted
        .control(
            &services,
            interrupted.clone(),
            interrupted.revision,
            "run.recover",
            &json!({"confirmation":"I stopped every worker process for this project"}),
            h.wire.clone(),
            restarted.generation(),
        )
        .await
        .unwrap();
    let adopted = restarted.custody(&services, &recovered).unwrap();
    assert_eq!(adopted.clock.worked_ms, run.clock.worked_ms);
    assert_eq!(adopted.spendable_ms(), run.spendable_ms());
}

#[tokio::test]
async fn deadline_before_first_dispatch_charges_reserved_preparation_before_close() {
    let h = Harness::new();
    let (record, services, run) = h.seed().await;
    let run = services
        .journal
        .change(
            run.fence(),
            build_runs::Change::Pause {
                active_ms: record.request.total_ms - 2000,
            },
        )
        .unwrap();
    let run = services
        .journal
        .change(run.fence(), build_runs::Change::Resume)
        .unwrap();
    h.router
        .mutate(&services, record.id, |record| {
            record.worked_ms = run.clock.worked_ms;
            record.event("Retained measured preparation before resumed empty reservation")
        })
        .await
        .unwrap();
    let reached = Arc::new(tokio::sync::Notify::new());
    let released = Arc::new(tokio::sync::Notify::new());
    *h.router.0.clock_boundary.lock().unwrap() =
        Some((Phase::Preparing, reached.clone(), released.clone()));
    h.router
        .spawn_actor(
            services.clone(),
            record.id,
            h.wire.clone(),
            h.router.generation(),
        )
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), reached.notified())
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    released.notify_one();
    let closed = h
        .wait(record.id, |record| record.phase == Phase::Closed)
        .await;
    let run = h.router.custody(&services, &closed).unwrap();
    assert!(closed.worked_ms >= closed.request.total_ms);
    assert_eq!(closed.worked_ms, run.clock.worked_ms);
    assert!(run.sessions.is_empty() && h.script.starts.lock().unwrap().is_empty());
}

#[cfg(any(target_os = "macos", windows))]
#[tokio::test]
async fn native_capture_quote_admission_exact_images_and_completed_ledger_are_scoped_and_single_use(
) {
    use super::super::proofs::HiddenReceiptStore as Captures;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let exact_dir = if cfg!(windows) {
        r"C:\private\exact-build\dist"
    } else {
        "/private/exact-build/dist"
    };
    let mut h = Harness::new();
    let captures = Captures::new(&h.router.0.authority);
    let providers = Arc::new(crate::providers::ProvidersStore::new(
        h.router.0.authority.clone(),
    ));
    h.router = h.router.with_proofs(
        captures.clone(),
        crate::build_execution::judge::tests::native_registry(),
        providers,
    );
    let (record, services, _) = h.seed().await;
    let receipt = Uuid::new_v4();
    let frame = Uuid::new_v4();
    let mut png = vec![];
    {
        let mut encoder = png::Encoder::new(&mut png, 844, 390);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&vec![127; 844 * 390 * 4])
            .unwrap();
    }
    // Native store fixtures exercise the real immutable reader; no browser/model result is claimed.
    let _ = captures.hidden_receipts().unwrap();
    let root = record.root.canonical.to_string_lossy();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut receipt_data = json!({"id":receipt,"scope":{"projectRoot":root,"ownerId":"owner","machineId":"machine","sessionId":null},
        "source":{"artifactId":Uuid::new_v4(),"originRoot":root,"exactBuild":{"requestedRoot":root,"checkoutHead":record.origin_head,"inputTree":git(&h.root,&["rev-parse","HEAD^{tree}"]),"outputRevision":"b".repeat(64)},
            "revision":"b".repeat(64),"gitCommit":record.origin_head,"observedHead":record.origin_head,"directory":exact_dir,"entry":"index.html","files":1,"bytes":1},
        "state":"completed","startedAt":now,"finishedAt":now,"frames":[{"id":frame,"sha256":super::super::judge::sha(&png),"bytes":png.len(),"width":844,"height":390,"capturedAt":now,"actionIndex":0}],"latestFrame":frame,"actions":[],"observations":[],"report":null,"error":null});
    let receipt_path = h
        .router
        .0
        .authority
        .join(format!("hidden-playtests/receipts/{receipt}.json"));
    let frame_path = h
        .router
        .0
        .authority
        .join(format!("hidden-playtests/frames/{frame}.png"));
    let write = |path: &std::path::Path, bytes: &[u8]| {
        std::fs::write(path, bytes).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    };
    write(&receipt_path, &serde_json::to_vec(&receipt_data).unwrap());
    write(&frame_path, &png);
    let read = h
        .answer("proof.read", json!({"id":record.id}))
        .await
        .unwrap();
    assert_eq!(read["captures"][0]["id"], receipt.to_string());
    assert!(read["workers"].as_array().unwrap().is_empty());
    let quoted = h.answer("judge.quote",json!({"id":record.id,"revision":record.revision,"targetReceiptId":receipt,"targetFrameId":frame,"buildReceiptId":receipt,"buildFrameId":frame,"model":"chosen-model","rubric":"Judge supplied native images."})).await.unwrap();
    let quote = &quoted["judgments"][0];
    let judge_id = quote["id"].clone();
    let revision = quoted["revision"].clone();
    let start = json!({"id":record.id,"revision":revision,"judgeId":judge_id,"promptSha256":quote["promptSha256"],"confirmation":"I accept this exact paid vision appraisal"});
    // Substituted exact-build provenance refuses the paid turn before any admission.
    receipt_data["source"]["exactBuild"]["outputRevision"] = json!("0".repeat(64));
    write(&receipt_path, &serde_json::to_vec(&receipt_data).unwrap());
    assert!(h.answer("judge.start", start.clone()).await.is_err());
    receipt_data["source"]["exactBuild"]["outputRevision"] = json!("b".repeat(64));
    write(&receipt_path, &serde_json::to_vec(&receipt_data).unwrap());
    // Disable after the final async authorization but before cancellation registration.
    // The quoted turn must remain unspent and no provider process may be admitted.
    let reached = Arc::new(tokio::sync::Notify::new());
    let released = Arc::new(tokio::sync::Notify::new());
    *h.router.0.judge_boundary.lock().unwrap() = Some((reached.clone(), released.clone()));
    let pending = h.answer("judge.start", start.clone());
    let interrupted = async {
        reached.notified().await;
        h.router.set_enabled(false);
        released.notify_one();
    };
    let (refused, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(pending, interrupted)
    })
    .await
    .unwrap();
    assert!(refused.is_err());
    assert_eq!(
        services.store.read(record.id).unwrap().judgments[0].state,
        super::super::judge::State::Quoted
    );
    assert!(h
        .router
        .0
        .proofs
        .as_ref()
        .unwrap()
        .jobs
        .lock()
        .unwrap()
        .is_empty());
    h.router.set_enabled(true);
    let accepted = h.answer("judge.start", start.clone()).await.unwrap();
    assert_eq!(accepted["judgments"][0]["state"], "running");
    assert!(h.answer("judge.start", start).await.is_err());
    let settled = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let current = services.store.read(record.id).unwrap();
            if current.judgments[0].state != super::super::judge::State::Running {
                break current;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        settled.judgments[0].state,
        super::super::judge::State::Complete
    );
    assert_eq!(
        settled.judgments[0].actual_model.as_deref(),
        Some("actual-model")
    );
    assert_eq!(settled.judgments[0].build.source_directory, exact_dir);
    settled.validate().unwrap();
    receipt_data["scope"]["ownerId"] = json!("another-owner");
    write(&receipt_path, &serde_json::to_vec(&receipt_data).unwrap());
    assert!(h
        .answer("proof.read", json!({"id":record.id}))
        .await
        .unwrap()["captures"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(h
        .answer(
            "proof.frame",
            json!({"id":record.id,"receiptId":receipt,"frameId":frame})
        )
        .await
        .is_err());
    // A closed execution can still have an interrupted independent judge. Restart must
    // mark that judgment uncertain even though ordinary closed-run recovery is skipped.
    let mut interrupted = services.store.read(record.id).unwrap();
    let revision = interrupted.revision;
    interrupted.phase = Phase::Closed;
    interrupted.judgments[0].state = super::super::judge::State::Running;
    interrupted.judgments[0].appraisal = None;
    interrupted
        .event("Simulated interruption of an independent judge on a closed run")
        .unwrap();
    services.store.save(&interrupted, Some(revision)).unwrap();
    drop(services);
    *h.router.0.services.lock().unwrap() = None;
    let restarted = h.fresh_router();
    let recovered = restarted.services().unwrap().store.read(record.id).unwrap();
    assert_eq!(recovered.phase, Phase::Closed);
    assert_eq!(
        recovered.judgments[0].state,
        super::super::judge::State::Uncertain
    );
    assert!(recovered.judgments[0].appraisal.is_none());
    assert_eq!(
        recovered.judgments[0].raw_reply,
        interrupted.judgments[0].raw_reply
    );
}
