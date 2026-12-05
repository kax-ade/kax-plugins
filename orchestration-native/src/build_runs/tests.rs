use super::*;
use std::path::Path;
use std::time::Duration;

pub(super) fn admission(root: &Path) -> Admission {
    std::fs::create_dir_all(root).unwrap();
    Admission {
        purpose: Purpose::Build,
        operation_id: Uuid::new_v4(),
        owner: "owner-a".into(),
        conversation_session_id: "ordinary-chat".into(),
        project_root: root.to_str().unwrap().into(),
        snapshot_sha256: "ab".repeat(32),
        limits: Limits {
            working_ms: 600_000,
            wrap_ms: 60_000,
            parallel_workers: 2,
        },
    }
}

fn fixture() -> (tempfile::TempDir, RunStore, Admission) {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::open_for_test(dir.path().join("custody"), Uuid::new_v4()).unwrap();
    let request = admission(&dir.path().join("project"));
    (dir, store, request)
}

fn activate(store: &RunStore, request: Admission) -> Run {
    let run = store.reserve(request).unwrap();
    let run = store
        .change(
            run.fence(),
            Change::RecordSession {
                session_id: format!("lead-{}", run.id),
                role: SessionRole::Lead {},
            },
        )
        .unwrap();
    store.change(run.fence(), Change::Activate).unwrap()
}

#[test]
fn durable_reservation_is_idempotent_and_other_operation_cannot_take_the_project() {
    let (dir, store, request) = fixture();
    let run = store.reserve(request.clone()).unwrap();
    let reopened = RunStore::open_for_test(dir.path().join("custody"), Uuid::new_v4()).unwrap();
    assert_eq!(reopened.reserve(request.clone()).unwrap(), run);
    let mut other = request.clone();
    other.operation_id = Uuid::new_v4();
    assert!(matches!(reopened.reserve(other), Err(Error::Occupied)));
    let mut changed = request;
    changed.snapshot_sha256 = "cd".repeat(32);
    assert!(matches!(store.reserve(changed), Err(Error::Invalid(_))));
    assert_eq!(store.list().unwrap(), vec![run]);
}

#[test]
fn identical_operation_retry_survives_a_missing_project_without_reinterpreting_the_commission() {
    let (_dir, store, request) = fixture();
    let run = store.reserve(request.clone()).unwrap();
    std::fs::remove_dir(&request.project_root).unwrap();
    assert_eq!(store.reserve(request.clone()).unwrap(), run);
    let mut changed = request;
    changed.operation_id = Uuid::new_v4();
    assert!(matches!(store.reserve(changed), Err(Error::Io(_))));
    assert_eq!(store.list().unwrap(), vec![run]);
}

#[test]
fn acceptance_does_not_imply_launch_without_a_separate_lead_receipt() {
    let (_dir, store, request) = fixture();
    let run = store.reserve(request).unwrap();
    assert_eq!(run.phase, Phase::Reserved);
    assert!(run.sessions.is_empty());
    assert!(matches!(
        store.change(run.fence(), Change::Activate),
        Err(Error::Phase)
    ));
    assert_eq!(store.list().unwrap()[0], run);
}

#[test]
fn build_reservation_can_pause_before_native_dispatch_without_losing_preparation_time() {
    let (_dir, store, request) = fixture();
    let reserved = store.reserve(request).unwrap();
    let paused = store
        .change(reserved.fence(), Change::Pause { active_ms: 123 })
        .unwrap();
    assert_eq!(paused.phase, Phase::Paused);
    assert_eq!(paused.clock.worked_ms, 123);
    assert!(paused.sessions.is_empty());
    assert_eq!(store.list().unwrap()[0], paused);
    let resumed = store.change(paused.fence(), Change::Resume).unwrap();
    assert_eq!(resumed.spendable_ms(), 600_000 - 123);
}

#[test]
fn paused_custody_blocks_another_run_and_same_budget_resume_fences_old_callbacks() {
    let (_dir, store, request) = fixture();
    let run = activate(&store, request.clone());
    let stale = run.fence();
    let run = store
        .change(run.fence(), Change::Pause { active_ms: 123_456 })
        .unwrap();
    let mut other = request;
    other.operation_id = Uuid::new_v4();
    assert!(matches!(store.reserve(other), Err(Error::Occupied)));
    let run = store.change(run.fence(), Change::Resume).unwrap();
    assert_eq!(run.spendable_ms(), 476_544);
    assert_eq!(run.generation, 2);
    assert!(matches!(
        store.change(stale, Change::Checkpoint { active_ms: 500_000 }),
        Err(Error::Stale)
    ));
    let mut wrong_generation = run.fence();
    wrong_generation.generation = 1;
    assert!(matches!(
        store.change(
            wrong_generation,
            Change::Close {
                active_ms: 0,
                outcome: Outcome::Stopped,
                settled_sessions: run.sessions.keys().cloned().collect(),
            }
        ),
        Err(Error::Stale)
    ));
    assert_eq!(store.list().unwrap()[0], run);
}

#[test]
fn cumulative_samples_do_not_double_charge_and_backwards_samples_leave_committed_state_intact() {
    let (_dir, store, request) = fixture();
    let run = activate(&store, request);
    let run = store
        .change(run.fence(), Change::Checkpoint { active_ms: 10_000 })
        .unwrap();
    let run = store
        .change(run.fence(), Change::Checkpoint { active_ms: 10_000 })
        .unwrap();
    assert_eq!(run.clock.worked_ms, 10_000);
    assert!(matches!(
        store.change(run.fence(), Change::Checkpoint { active_ms: 9_999 }),
        Err(Error::Invalid(_))
    ));
    assert_eq!(store.list().unwrap()[0], run);
}

#[test]
fn waiting_and_paused_intervals_cannot_be_charged_and_resume_uses_the_original_budget() {
    let (_dir, store, request) = fixture();
    let run = activate(&store, request);
    let run = store
        .change(
            run.fence(),
            Change::Wait {
                active_ms: 120_000,
                reason: WaitReason::ProviderReset {
                    reset_unix_ms: Some(123_456),
                },
            },
        )
        .unwrap();
    assert_eq!(run.clock.worked_ms, 120_000);
    assert!(matches!(
        store.change(run.fence(), Change::Pause { active_ms: 200_000 }),
        Err(Error::Invalid(_))
    ));
    let run = store
        .change(run.fence(), Change::Pause { active_ms: 120_000 })
        .unwrap();
    let run = store.change(run.fence(), Change::Resume).unwrap();
    let run = store
        .change(run.fence(), Change::Checkpoint { active_ms: 30_000 })
        .unwrap();
    assert_eq!(run.clock.worked_ms, 150_000);
    assert_eq!(run.spendable_ms(), 450_000);
}

#[test]
fn active_clock_counts_interval_union_without_charging_inactive_time() {
    let mut clock = ActiveClock::default();
    assert_eq!(clock.sample(Duration::from_secs(10), true).unwrap(), 0);
    assert_eq!(clock.sample(Duration::from_secs(15), false).unwrap(), 5_000);
    assert_eq!(
        clock.sample(Duration::from_secs(1000), true).unwrap(),
        5_000
    );
    assert_eq!(
        clock.sample(Duration::from_secs(1002), true).unwrap(),
        7_000
    );
    assert!(clock.sample(Duration::from_secs(1001), false).is_err());
    assert_eq!(
        clock.sample(Duration::from_secs(1003), false).unwrap(),
        8_000
    );
}

#[test]
fn sub_millisecond_samples_keep_precision_until_the_cumulative_charge() {
    let mut clock = ActiveClock::default();
    clock.sample(Duration::ZERO, true).unwrap();
    assert_eq!(clock.sample(Duration::from_micros(600), false).unwrap(), 0);
    clock.sample(Duration::from_micros(800), true).unwrap();
    assert_eq!(clock.sample(Duration::from_micros(1400), false).unwrap(), 1);
}

#[test]
fn wrap_request_survives_pause_and_resume_cannot_restart_work() {
    let (_dir, store, request) = fixture();
    let run = activate(&store, request);
    let run = store
        .change(run.fence(), Change::Wrap { active_ms: 10_000 })
        .unwrap();
    let run = store
        .change(run.fence(), Change::Pause { active_ms: 11_000 })
        .unwrap();
    let run = store.change(run.fence(), Change::Resume).unwrap();
    assert_eq!(run.phase, Phase::WrappingUp);
    assert!(run.wrap_requested);
    assert!(matches!(
        store.change(
            run.fence(),
            Change::RecordSession {
                session_id: "late-worker".into(),
                role: SessionRole::Worker {
                    worker_id: Uuid::new_v4()
                }
            }
        ),
        Err(Error::Phase)
    ));
}

#[test]
fn exhausted_working_time_grants_only_wrap_up_and_never_a_fresh_budget() {
    let (_dir, store, request) = fixture();
    let run = activate(&store, request);
    let run = store
        .change(run.fence(), Change::Pause { active_ms: 560_000 })
        .unwrap();
    let run = store.change(run.fence(), Change::Resume).unwrap();
    assert_eq!(run.phase, Phase::WrappingUp);
    assert_eq!(run.spendable_ms(), 40_000);
}

#[test]
fn crash_repair_retains_custody_and_repeated_recovery_never_grants_unknown_time() {
    let (dir, store, request) = fixture();
    let run = activate(&store, request.clone());
    let run = store
        .change(run.fence(), Change::Checkpoint { active_ms: 50_000 })
        .unwrap();
    let fresh = RunStore::open_for_test(dir.path().join("custody"), Uuid::new_v4()).unwrap();
    let repaired = fresh
        .recover_interrupted(run.runtime_owner)
        .unwrap()
        .remove(0);
    assert_eq!(repaired.phase, Phase::RecoveryRequired);
    assert!(repaired.clock.uncertain);
    assert_eq!(repaired.clock.worked_ms, 50_000);
    assert_eq!(repaired.spendable_ms(), 0);
    assert_eq!(
        fresh.recover_interrupted(run.runtime_owner).unwrap(),
        vec![repaired.clone()]
    );
    assert!(matches!(
        store.change(run.fence(), Change::Checkpoint { active_ms: 100_000 }),
        Err(Error::Stale)
    ));
    // The repaired record still belongs to the old runtime; no arbitrary new runtime can resume it.
    assert!(matches!(
        fresh.change(repaired.fence(), Change::Resume),
        Err(Error::Stale)
    ));
    assert!(matches!(
        store.change(repaired.fence(), Change::Resume),
        Err(Error::UncertainClock)
    ));
    assert!(matches!(
        store.change(
            repaired.fence(),
            Change::Close {
                active_ms: 50_000,
                outcome: Outcome::Abandoned,
                settled_sessions: repaired.sessions.keys().cloned().collect(),
            }
        ),
        Err(Error::Phase)
    ));
    let mut other = request;
    other.operation_id = Uuid::new_v4();
    assert!(matches!(fresh.reserve(other), Err(Error::Occupied)));
}

#[test]
fn repair_is_scoped_to_the_reconciled_dead_runtime_and_leaves_other_daemons_work_intact() {
    let (dir, first, request) = fixture();
    let run_a = activate(&first, request);
    let second = RunStore::open_for_test(dir.path().join("custody"), Uuid::new_v4()).unwrap();
    let run_b = activate(&second, admission(&dir.path().join("project-b")));
    let third = RunStore::open_for_test(dir.path().join("custody"), Uuid::new_v4()).unwrap();
    let records = third.recover_interrupted(run_a.runtime_owner).unwrap();
    assert_eq!(
        records.iter().find(|run| run.id == run_b.id).unwrap(),
        &run_b
    );
    assert!(matches!(
        first.change(run_b.fence(), Change::Pause { active_ms: 1 }),
        Err(Error::Stale)
    ));
    assert!(matches!(
        second.recover_interrupted(run_b.runtime_owner),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn accepted_but_not_launched_commission_stays_reserved_to_the_same_run_after_crash() {
    let (dir, old, request) = fixture();
    let accepted = old.reserve(request.clone()).unwrap();
    let fresh = RunStore::open_for_test(dir.path().join("custody"), Uuid::new_v4()).unwrap();
    let recovered = fresh
        .recover_interrupted(accepted.runtime_owner)
        .unwrap()
        .remove(0);
    assert_eq!(recovered.id, accepted.id);
    assert!(recovered.sessions.is_empty());
    assert_eq!(fresh.reserve(request).unwrap(), recovered);
    assert_eq!(recovered.spendable_ms(), 0);
}

#[test]
fn session_receipts_cannot_replace_conversation_identity_or_another_runs_lead() {
    let (dir, store, request) = fixture();
    let reserved = store.reserve(request).unwrap();
    assert!(matches!(
        store.change(
            reserved.fence(),
            Change::RecordSession {
                session_id: "ordinary-chat".into(),
                role: SessionRole::Lead {}
            }
        ),
        Err(Error::Invalid(_))
    ));
    assert_eq!(store.list().unwrap(), vec![reserved.clone()]);
    let run = store
        .change(
            reserved.fence(),
            Change::RecordSession {
                session_id: "real-run-lead".into(),
                role: SessionRole::Lead {},
            },
        )
        .unwrap();
    assert!(matches!(
        store.change(
            run.fence(),
            Change::RecordSession {
                session_id: "second-lead".into(),
                role: SessionRole::Lead {}
            }
        ),
        Err(Error::Invalid(_))
    ));
    let other = store.reserve(admission(&dir.path().join("other"))).unwrap();
    assert!(matches!(
        store.change(
            other.fence(),
            Change::RecordSession {
                session_id: "real-run-lead".into(),
                role: SessionRole::Lead {}
            }
        ),
        Err(Error::Invalid(_))
    ));
    assert_eq!(store.list().unwrap()[0], run);
}

#[test]
fn stopped_failed_and_incomplete_are_distinct_terminal_outcomes_and_idempotency_never_relaunches_them(
) {
    let (dir, store, _) = fixture();
    for (index, outcome) in [
        Outcome::Stopped,
        Outcome::Failed,
        Outcome::Incomplete,
        Outcome::Abandoned,
    ]
    .into_iter()
    .enumerate()
    {
        let request = admission(&dir.path().join(format!("p{index}")));
        let run = activate(&store, request.clone());
        let closed = store
            .change(
                run.fence(),
                Change::Close {
                    active_ms: 100,
                    outcome,
                    settled_sessions: run.sessions.keys().cloned().collect(),
                },
            )
            .unwrap();
        assert_eq!(closed.outcome, Some(outcome));
        assert_eq!(closed.phase, Phase::Closed);
        assert_eq!(closed.spendable_ms(), 0);
        assert_eq!(store.reserve(request.clone()).unwrap(), closed);
        let mut new = request;
        new.operation_id = Uuid::new_v4();
        assert_ne!(store.reserve(new).unwrap().id, closed.id);
    }
}

#[test]
fn bounded_history_reports_omissions_without_losing_clock_custody_or_sessions() {
    let (_dir, store, request) = fixture();
    let mut run = activate(&store, request.clone());
    for active_ms in 1..=140 {
        run = store
            .change(run.fence(), Change::Checkpoint { active_ms })
            .unwrap();
    }
    assert_eq!(run.journal.len(), MAX_EVENTS);
    assert_eq!(run.omitted_events + run.journal.len() as u64, run.revision);
    assert!(run.omitted_events > 0);
    assert_eq!(run.clock.worked_ms, 140);
    assert_eq!(run.sessions.len(), 1);
    let mut second = request;
    second.operation_id = Uuid::new_v4();
    assert!(matches!(store.reserve(second), Err(Error::Occupied)));
}

#[test]
fn malformed_newer_or_inconsistent_state_refuses_mutation_without_overwriting_bytes() {
    let (dir, store, request) = fixture();
    let run = store.reserve(request.clone()).unwrap();
    let path = dir.path().join("custody/journal.json");
    let valid: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut future = valid.clone();
    future["version"] = 999.into();
    let mut inconsistent = valid.clone();
    inconsistent["runs"][0]["revision"] = 88.into();
    let mut unknown = valid;
    unknown["unexpected"] = true.into();
    for bytes in [
        b"{truncated".to_vec(),
        serde_json::to_vec(&future).unwrap(),
        serde_json::to_vec(&inconsistent).unwrap(),
        serde_json::to_vec(&unknown).unwrap(),
    ] {
        std::fs::write(&path, &bytes).unwrap();
        assert!(store.list().is_err());
        assert!(store.reserve(request.clone()).is_err());
        assert!(store.change(run.fence(), Change::Activate).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn oversized_state_refuses_admission_without_replacing_it() {
    let (dir, store, request) = fixture();
    store.reserve(request.clone()).unwrap();
    let path = dir.path().join("custody/journal.json");
    std::fs::write(&path, vec![b' '; MAX_BYTES + 1]).unwrap();
    assert!(matches!(store.reserve(request), Err(Error::Capacity)));
    assert_eq!(
        std::fs::metadata(path).unwrap().len(),
        (MAX_BYTES + 1) as u64
    );
}

#[test]
fn admission_capacity_never_discards_unfinished_runs() {
    let (dir, store, _) = fixture();
    for index in 0..MAX_RUNS {
        store
            .reserve(admission(&dir.path().join(format!("p{index}"))))
            .unwrap();
    }
    assert!(matches!(
        store.reserve(admission(&dir.path().join("overflow"))),
        Err(Error::Capacity)
    ));
    assert_eq!(store.list().unwrap().len(), MAX_RUNS);
}

#[test]
fn invalid_limits_digest_and_operation_identity_have_no_committed_effect() {
    let (_dir, store, request) = fixture();
    let mut rows = Vec::new();
    let mut item = request.clone();
    item.limits.parallel_workers = 0;
    rows.push(item);
    let mut item = request.clone();
    item.limits.wrap_ms = item.limits.working_ms;
    rows.push(item);
    let mut item = request.clone();
    item.snapshot_sha256 = "not-a-digest".into();
    rows.push(item);
    let mut item = request;
    item.operation_id = Uuid::nil();
    rows.push(item);
    for item in rows {
        assert!(store.reserve(item).is_err());
    }
    assert!(store.list().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn canonical_project_aliases_share_custody_and_linked_state_or_lock_is_refused() {
    use std::os::unix::fs::symlink;
    let (dir, store, request) = fixture();
    store.reserve(request.clone()).unwrap();
    let alias = dir.path().join("project-alias");
    symlink(&request.project_root, &alias).unwrap();
    let mut other = request;
    other.operation_id = Uuid::new_v4();
    other.project_root = alias.to_str().unwrap().into();
    assert!(matches!(store.reserve(other), Err(Error::Occupied)));
    let authority = dir.path().join("custody");
    symlink(&authority, dir.path().join("linked-authority")).unwrap();
    assert!(RunStore::open_for_test(dir.path().join("linked-authority"), Uuid::new_v4()).is_err());
    for file in ["journal.json", "journal.lock"] {
        let target = authority.join(file);
        let saved = authority.join(format!("saved-{file}"));
        std::fs::rename(&target, &saved).unwrap();
        symlink(&saved, &target).unwrap();
        assert!(store.list().is_err());
        std::fs::remove_file(&target).unwrap();
        std::fs::rename(&saved, &target).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn failed_publication_retains_the_previous_document_and_no_usable_new_reservation() {
    use std::os::unix::fs::PermissionsExt as _;
    let (dir, store, request) = fixture();
    let prior = store.reserve(request).unwrap();
    let authority = dir.path().join("custody");
    let before = std::fs::read(authority.join("journal.json")).unwrap();
    let other = admission(&dir.path().join("other-project"));
    std::fs::set_permissions(&authority, std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = store.reserve(other.clone());
    std::fs::set_permissions(&authority, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.is_err());
    assert_eq!(
        std::fs::read(authority.join("journal.json")).unwrap(),
        before
    );
    assert_eq!(store.list().unwrap(), vec![prior]);
    assert_eq!(store.reserve(other).unwrap().phase, Phase::Reserved);
    let permissions = std::fs::metadata(authority.join("journal.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(permissions & 0o777, 0o600);
}

// This helper is ignored in normal suites; its parent explicitly runs it in separate OS processes.
#[test]
#[ignore = "subprocess entry point for cross-process custody test"]
fn reservation_process_child() {
    let authority = std::env::var_os("CADRE_BUILD_CUSTODY_TEST_AUTHORITY").unwrap();
    let project = std::env::var_os("CADRE_BUILD_CUSTODY_TEST_PROJECT").unwrap();
    let store = RunStore::open_for_test(authority, Uuid::new_v4()).unwrap();
    match store.reserve(admission(Path::new(&project))) {
        Ok(_) => println!("CUSTODY_WON"),
        Err(Error::Occupied) => println!("CUSTODY_OCCUPIED"),
        Err(error) => panic!("unexpected admission result: {error}"),
    }
}

#[test]
fn separate_native_processes_contend_on_the_same_authority_without_double_admission() {
    use std::process::Stdio;
    let (dir, store, request) = fixture();
    let spawn = || {
        cadre_process::command(std::env::current_exe().unwrap())
            .args([
                "build_runs::tests::reservation_process_child",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env(
                "CADRE_BUILD_CUSTODY_TEST_AUTHORITY",
                dir.path().join("custody"),
            )
            .env("CADRE_BUILD_CUSTODY_TEST_PROJECT", &request.project_root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let a = spawn();
    let b = spawn();
    let a = a.wait_with_output().unwrap();
    let b = b.wait_with_output().unwrap();
    assert!(a.status.success(), "{}", String::from_utf8_lossy(&a.stderr));
    assert!(b.status.success(), "{}", String::from_utf8_lossy(&b.stderr));
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&a.stdout),
        String::from_utf8_lossy(&b.stdout)
    );
    assert_eq!(output.matches("CUSTODY_WON").count(), 1, "{output}");
    assert_eq!(output.matches("CUSTODY_OCCUPIED").count(), 1, "{output}");
    assert_eq!(store.list().unwrap().len(), 1);
}

#[test]
fn clean_paused_recovery_requires_explicit_adoption_without_spending_or_losing_budget() {
    let (dir, old, request) = fixture();
    let run = activate(&old, request);
    let paused = old
        .change(run.fence(), Change::Pause { active_ms: 80_000 })
        .unwrap();
    let replacement_owner = Uuid::new_v4();
    let fresh = RunStore::open_for_test(dir.path().join("custody"), replacement_owner).unwrap();
    assert_eq!(
        fresh.recover_interrupted(paused.runtime_owner).unwrap(),
        vec![paused.clone()]
    );
    assert!(matches!(
        fresh.change(paused.fence(), Change::Resume),
        Err(Error::Stale)
    ));
    let adopted = fresh
        .adopt_paused(paused.fence(), paused.runtime_owner)
        .unwrap();
    assert_eq!(adopted.phase, Phase::Paused);
    assert_eq!(adopted.clock.worked_ms, 80_000);
    assert_eq!(adopted.spendable_ms(), 520_000);
    assert_eq!(adopted.runtime_owner, replacement_owner);
    assert_eq!(adopted.generation, paused.generation + 1);
    assert!(matches!(
        old.change(adopted.fence(), Change::Resume),
        Err(Error::Stale)
    ));
    assert!(matches!(
        fresh.adopt_paused(paused.fence(), paused.runtime_owner),
        Err(Error::Stale)
    ));
    let resumed = fresh.change(adopted.fence(), Change::Resume).unwrap();
    assert_eq!(resumed.phase, Phase::Active);
    assert_eq!(resumed.spendable_ms(), 520_000);
}

#[test]
fn unknown_reset_and_external_blockers_survive_pause_and_refuse_resume_or_wrap() {
    for reason in [
        WaitReason::ProviderReset {
            reset_unix_ms: None,
        },
        WaitReason::ExternalPrerequisite {
            code: "missing-engine".into(),
        },
    ] {
        let (_dir, store, request) = fixture();
        let run = activate(&store, request);
        let waiting = store
            .change(
                run.fence(),
                Change::Wait {
                    active_ms: 100,
                    reason: reason.clone(),
                },
            )
            .unwrap();
        assert!(matches!(
            store.change(waiting.fence(), Change::Resume),
            Err(Error::Phase)
        ));
        assert!(matches!(
            store.change(waiting.fence(), Change::Wrap { active_ms: 100 }),
            Err(Error::Phase)
        ));
        let paused = store
            .change(waiting.fence(), Change::Pause { active_ms: 100 })
            .unwrap();
        assert_eq!(paused.wait_reason, Some(reason));
        assert!(matches!(
            store.change(paused.fence(), Change::Resume),
            Err(Error::Phase)
        ));
        assert_eq!(store.list().unwrap(), vec![paused]);
    }
}

#[test]
fn actual_overrun_is_recorded_honestly_and_wrap_threshold_refuses_new_workers() {
    let (_dir, store, request) = fixture();
    let run = activate(&store, request);
    let wrapping = store
        .change(run.fence(), Change::Checkpoint { active_ms: 540_000 })
        .unwrap();
    assert_eq!(wrapping.phase, Phase::WrappingUp);
    assert!(wrapping.wrap_requested);
    assert!(matches!(
        store.change(
            wrapping.fence(),
            Change::RecordSession {
                session_id: "late".into(),
                role: SessionRole::Worker {
                    worker_id: Uuid::new_v4()
                }
            }
        ),
        Err(Error::Phase)
    ));
    let overrun = store
        .change(wrapping.fence(), Change::Checkpoint { active_ms: 610_000 })
        .unwrap();
    assert_eq!(overrun.clock.worked_ms, 610_000);
    assert_eq!(overrun.spendable_ms(), 0);
}

#[test]
fn events_retain_checkpoint_wait_and_settlement_facts_and_close_refuses_missing_sessions() {
    let (_dir, store, request) = fixture();
    let run = activate(&store, request);
    let waiting = store
        .change(
            run.fence(),
            Change::Wait {
                active_ms: 123,
                reason: WaitReason::Approval,
            },
        )
        .unwrap();
    assert_eq!(waiting.journal.last().unwrap().state.clock.worked_ms, 123);
    let paused = store
        .change(waiting.fence(), Change::Pause { active_ms: 123 })
        .unwrap();
    assert_eq!(
        paused.journal[3].state.wait_reason,
        Some(WaitReason::Approval)
    );
    assert!(matches!(
        store.change(
            paused.fence(),
            Change::Close {
                active_ms: 123,
                outcome: Outcome::Stopped,
                settled_sessions: vec![]
            }
        ),
        Err(Error::Invalid(_))
    ));
    let sessions: Vec<_> = paused.sessions.keys().cloned().collect();
    let closed = store
        .change(
            paused.fence(),
            Change::Close {
                active_ms: 123,
                outcome: Outcome::Stopped,
                settled_sessions: sessions.clone(),
            },
        )
        .unwrap();
    assert_eq!(
        closed.journal.last().unwrap().settled_sessions,
        Some(sessions)
    );
    assert_eq!(
        closed.journal.last().unwrap().state.outcome,
        Some(Outcome::Stopped)
    );
}

#[test]
fn syntax_valid_impossible_journals_and_noncanonical_roots_fail_closed() {
    let (dir, store, request) = fixture();
    store.reserve(request.clone()).unwrap();
    let path = dir.path().join("custody/journal.json");
    let valid: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut closed_event = valid.clone();
    closed_event["runs"][0]["journal"][0]["kind"] = "closed".into();
    let mut active_snapshot = valid.clone();
    active_snapshot["runs"][0]["phase"] = "active".into();
    let mut fake_closed = valid.clone();
    fake_closed["runs"][0]["phase"] = "closed".into();
    fake_closed["runs"][0]["outcome"] = "stopped".into();
    fake_closed["runs"][0]["journal"][0]["kind"] = "closed".into();
    fake_closed["runs"][0]["journal"][0]["state"]["phase"] = "closed".into();
    fake_closed["runs"][0]["journal"][0]["state"]["outcome"] = "stopped".into();
    fake_closed["runs"][0]["journal"][0]["settled_sessions"] = serde_json::json!([]);
    let mut relative_root = valid.clone();
    relative_root["runs"][0]["canonical_root"] = "relative".into();
    let mut alias_root = valid;
    alias_root["runs"][0]["canonical_root"] = format!("{}/../project", request.project_root).into();
    for invalid in [
        closed_event,
        active_snapshot,
        fake_closed,
        relative_root,
        alias_root,
    ] {
        let bytes = serde_json::to_vec(&invalid).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(matches!(store.list(), Err(Error::Invalid(_))));
        assert!(store.reserve(request.clone()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn case_aliases_on_case_insensitive_filesystems_cannot_take_separate_custody() {
    let (dir, store, _) = fixture();
    let root = dir.path().join("ProjectCase");
    let request = admission(&root);
    let alias = dir.path().join("projectcase");
    if !alias.exists() {
        // This behavioral case is specific to case-insensitive filesystems; other alias cases
        // are independently exercised on every Unix host by the symlink custody test.
        return;
    }
    store.reserve(request.clone()).unwrap();
    let mut other = request;
    other.operation_id = Uuid::new_v4();
    other.project_root = alias.to_str().unwrap().into();
    assert!(matches!(store.reserve(other), Err(Error::Occupied)));
    assert_eq!(store.list().unwrap().len(), 1);
}

#[test]
fn custody_root_must_match_resolvable_immutable_admission_and_remain_a_directory() {
    let (dir, store, request) = fixture();
    store.reserve(request.clone()).unwrap();
    let path = dir.path().join("custody/journal.json");
    let original = std::fs::read(&path).unwrap();
    let other = dir.path().join("unrelated-project");
    std::fs::create_dir(&other).unwrap();
    let mut wrong: serde_json::Value = serde_json::from_slice(&original).unwrap();
    wrong["runs"][0]["canonical_root"] = std::fs::canonicalize(&other)
        .unwrap()
        .to_str()
        .unwrap()
        .into();
    let bytes = serde_json::to_vec(&wrong).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    assert!(matches!(store.list(), Err(Error::Invalid(_))));
    assert!(store.reserve(request.clone()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    std::fs::remove_dir(&request.project_root).unwrap();
    // Event custody witnesses still bind a run when the original requested folder is missing.
    assert!(matches!(store.list(), Err(Error::Invalid(_))));
    assert!(store.reserve(request.clone()).is_err());
    std::fs::write(&path, original).unwrap();
    std::fs::write(&request.project_root, b"no longer a directory").unwrap();
    assert!(matches!(store.list(), Err(Error::Invalid(_))));
    assert!(store.reserve(request).is_err());
}

#[test]
fn unknown_session_role_fields_in_snapshot_or_receipt_refuse_rewrite() {
    let (dir, store, request) = fixture();
    let run = activate(&store, request.clone());
    let session = run.sessions.keys().next().unwrap();
    let path = dir.path().join("custody/journal.json");
    let valid: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut snapshot = valid.clone();
    snapshot["runs"][0]["sessions"][session]["newer-field"] = true.into();
    let mut receipt = valid;
    receipt["runs"][0]["journal"][1]["session_receipt"][1]["newer-field"] = true.into();
    for invalid in [snapshot, receipt] {
        let bytes = serde_json::to_vec(&invalid).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(matches!(store.list(), Err(Error::Invalid(_))));
        assert!(store.reserve(request.clone()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn explicit_coordinator_custody_cannot_activate_a_timed_clock() {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::open(dir.path().join("custody"), Uuid::new_v4()).unwrap();
    let mut request = admission(&dir.path().join("project"));
    request.purpose = Purpose::Coordinator;
    let run = store.reserve(request).unwrap();
    let run = store
        .change(
            run.fence(),
            Change::RecordSession {
                session_id: "worker".into(),
                role: SessionRole::Lead {},
            },
        )
        .unwrap();
    assert!(store.change(run.fence(), Change::Activate).is_err());
    assert_eq!(store.list().unwrap()[0], run);
}
#[test]
fn manual_coordinator_reconciliation_is_fenced_audited_and_cannot_release_builds() {
    let dir = tempfile::tempdir().unwrap();
    let owner = Uuid::new_v4();
    let first = RunStore::open(dir.path().join("custody"), owner).unwrap();
    let mut request = admission(&dir.path().join("project"));
    request.purpose = Purpose::Coordinator;
    let run = first.reserve(request).unwrap();
    let run = first
        .change(
            run.fence(),
            Change::RecordSession {
                session_id: "worker".into(),
                role: SessionRole::Worker {
                    worker_id: Uuid::new_v4(),
                },
            },
        )
        .unwrap();
    let next = RunStore::open(dir.path().join("custody"), Uuid::new_v4()).unwrap();
    assert!(next
        .reconcile_coordinator(run.fence(), owner, vec![])
        .is_err());
    let closed = next
        .reconcile_coordinator(run.fence(), owner, vec!["worker".into()])
        .unwrap();
    assert_eq!(closed.phase, Phase::Closed);
    assert_eq!(closed.outcome, Some(Outcome::Abandoned));
    assert_eq!(closed.generation, run.generation + 1);
    assert_eq!(
        closed.journal.last().unwrap().kind,
        EventKind::CoordinatorReconciled
    );
    assert!(next
        .reconcile_coordinator(run.fence(), owner, vec!["worker".into()])
        .is_err());
    let build = next
        .reserve(admission(&dir.path().join("project")))
        .unwrap();
    assert!(next
        .reconcile_coordinator(build.fence(), build.runtime_owner, vec![])
        .is_err());
}
#[test]
fn completed_coordinator_custody_is_archived_without_losing_exact_retry_or_unfinished_records() {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::open(dir.path().join("custody"), Uuid::new_v4()).unwrap();
    let mut first = None;
    for index in 0..70 {
        let mut request = admission(&dir.path().join("project"));
        request.purpose = Purpose::Coordinator;
        let run = store.reserve(request.clone()).unwrap();
        let run = store
            .change(
                run.fence(),
                Change::RecordSession {
                    session_id: format!("archived-worker-{index}"),
                    role: SessionRole::Worker {
                        worker_id: Uuid::new_v4(),
                    },
                },
            )
            .unwrap();
        let closed = store
            .change(
                run.fence(),
                Change::Close {
                    active_ms: 0,
                    outcome: Outcome::Stopped,
                    settled_sessions: run.sessions.keys().cloned().collect(),
                },
            )
            .unwrap();
        if first.is_none() {
            first = Some((request, closed));
        }
    }
    let (request, closed) = first.unwrap();
    assert_eq!(store.reserve(request.clone()).unwrap(), closed);
    let mut changed = request;
    changed.owner = "another".into();
    assert!(store.reserve(changed).is_err());
    let mut alias = admission(&dir.path().join("project"));
    alias.conversation_session_id = "archived-worker-0".into();
    assert!(store.reserve(alias).is_err());
    let mut active_request = admission(&dir.path().join("project"));
    active_request.conversation_session_id = "new-chat".into();
    let active = store.reserve(active_request).unwrap();
    for session in ["archived-worker-0", "ordinary-chat"] {
        assert!(store
            .change(
                active.fence(),
                Change::RecordSession {
                    session_id: session.into(),
                    role: SessionRole::Lead {}
                }
            )
            .is_err());
    }
    assert!(store
        .list()
        .unwrap()
        .iter()
        .any(|run| run.id == active.id && run.phase == Phase::Reserved));
}

#[test]
fn build_lead_turns_are_distinct_and_wrap_allows_no_new_worker_receipts() {
    let (_dir, store, request) = fixture();
    let active = activate(&store, request);
    let turn = Uuid::new_v4();
    let active = store
        .change(
            active.fence(),
            Change::RecordSession {
                session_id: "review-1".into(),
                role: SessionRole::LeadTurn { turn_id: turn },
            },
        )
        .unwrap();
    assert!(store
        .change(
            active.fence(),
            Change::RecordSession {
                session_id: "review-duplicate".into(),
                role: SessionRole::LeadTurn { turn_id: turn }
            }
        )
        .is_err());
    let wrapped = store
        .change(active.fence(), Change::Wrap { active_ms: 100 })
        .unwrap();
    assert!(store
        .change(
            wrapped.fence(),
            Change::RecordSession {
                session_id: "late-worker".into(),
                role: SessionRole::Worker {
                    worker_id: Uuid::new_v4()
                }
            }
        )
        .is_err());
    let wrapped = store
        .change(
            wrapped.fence(),
            Change::RecordSession {
                session_id: "wrap-review".into(),
                role: SessionRole::LeadTurn {
                    turn_id: Uuid::new_v4(),
                },
            },
        )
        .unwrap();
    assert_eq!(wrapped.phase, Phase::WrappingUp);
    assert_eq!(wrapped.sessions.len(), 3);
}

#[test]
fn uncertain_build_hold_fences_callbacks_and_abandon_consumes_ceiling_with_exact_settlement() {
    let (_dir, store, request) = fixture();
    let active = activate(&store, request.clone());
    let held = store
        .change(active.fence(), Change::Hold { active_ms: 123 })
        .unwrap();
    assert_eq!(held.phase, Phase::RecoveryRequired);
    assert!(held.clock.uncertain);
    assert_eq!(held.clock.worked_ms, 123);
    assert!(held.generation > active.generation);
    assert!(store
        .change(active.fence(), Change::Checkpoint { active_ms: 124 })
        .is_err());
    assert!(store
        .abandon_interrupted_build(held.fence(), held.runtime_owner, vec![])
        .is_err());
    let closed = store
        .abandon_interrupted_build(
            held.fence(),
            held.runtime_owner,
            held.sessions.keys().cloned().collect(),
        )
        .unwrap();
    assert_eq!(closed.phase, Phase::Closed);
    assert_eq!(closed.outcome, Some(Outcome::Abandoned));
    assert_eq!(closed.clock.worked_ms, request.limits.working_ms);
    assert_eq!(closed.spendable_ms(), 0);
    closed.validate().unwrap();
    let mut next = request;
    next.operation_id = Uuid::new_v4();
    assert_eq!(store.reserve(next).unwrap().phase, Phase::Reserved);
}

#[test]
fn interrupted_build_abandon_transfers_runtime_only_after_exact_owner_reconciliation() {
    let (dir, store, request) = fixture();
    let active = activate(&store, request.clone());
    let next = RunStore::open(dir.path().join("custody"), Uuid::new_v4()).unwrap();
    next.recover_interrupted(active.runtime_owner).unwrap();
    let held = next.list().unwrap().remove(0);
    assert!(next
        .abandon_interrupted_build(
            held.fence(),
            Uuid::new_v4(),
            held.sessions.keys().cloned().collect()
        )
        .is_err());
    let closed = next
        .abandon_interrupted_build(
            held.fence(),
            active.runtime_owner,
            held.sessions.keys().cloned().collect(),
        )
        .unwrap();
    assert_ne!(closed.runtime_owner, active.runtime_owner);
    assert_eq!(closed.clock.worked_ms, request.limits.working_ms);
    assert_eq!(closed.outcome, Some(Outcome::Abandoned));
    closed.validate().unwrap();
}
