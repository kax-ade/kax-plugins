use super::*;
use crate::build_execution::model::Evidence;

fn custody(record: &Record) -> Run {
    let dir = tempfile::tempdir().unwrap();
    build_runs::RunStore::open(dir.path().join("custody"), record.runtime)
        .unwrap()
        .reserve(build_runs::Admission {
            purpose: build_runs::Purpose::Build,
            operation_id: record.id,
            owner: record.owner.clone(),
            conversation_session_id: record.conversation.clone(),
            project_root: record.root.canonical.to_string_lossy().into_owned(),
            snapshot_sha256: hex(&Sha256::digest(
                serde_json::to_vec(&record.request).unwrap(),
            )),
            limits: record.request.limits(),
        })
        .unwrap()
}

#[test]
fn report_requires_exact_custody_admission_and_rejects_publication_gaps() {
    let dir = tempfile::tempdir().unwrap();
    let record = crate::build_execution::tests::record(dir.path());
    let run = custody(&record);
    project(record.clone(), run.clone()).unwrap();
    for field in [
        "operation",
        "owner",
        "conversation",
        "root",
        "digest",
        "limits",
        "runtime",
        "clock",
        "closure",
    ] {
        let mut wrong = run.clone();
        match field {
            "operation" => wrong.admission.operation_id = Uuid::new_v4(),
            "owner" => wrong.admission.owner.push('x'),
            "conversation" => wrong.admission.conversation_session_id.push('x'),
            "root" => wrong.canonical_root.push('x'),
            "digest" => wrong.admission.snapshot_sha256 = "1".repeat(64),
            "limits" => wrong.admission.limits.working_ms += 1000,
            "runtime" => wrong.runtime_owner = Uuid::new_v4(),
            "clock" => wrong.clock.worked_ms = 1,
            "closure" => wrong.phase = build_runs::Phase::Closed,
            _ => unreachable!(),
        }
        assert!(project(record.clone(), wrong).is_err(), "{field}");
    }
}

#[test]
fn report_binds_frozen_commands_and_keeps_retained_versions_after_latest_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut record = crate::build_execution::tests::record(dir.path());
    // Shared fixture digest verifies the Rust field serialization used by the browser reader.
    assert_eq!(
        hex(&Sha256::digest(
            serde_json::to_vec(&record.request.checks[0]).unwrap()
        )),
        "3a6ebaf24cbccb11b35e819df1e8b90eda4225dae7d1db15be94d85a47eed53f"
    );
    let sha = "2".repeat(40);
    record.evidence.push(Evidence {
        commit: sha.clone(),
        check_id: "smoke".into(),
        command_sha256: hex(&Sha256::digest(
            serde_json::to_vec(&record.request.checks[0]).unwrap(),
        )),
        exit_code: Some(0),
        timed_out: false,
        output_sha256: "3".repeat(64),
        output: String::new(),
        omitted_bytes: 0,
        elapsed_ms: 1,
        unchanged: true,
    });
    record.first_passing = Some(sha.clone());
    record.latest_passing = Some(sha.clone());
    let run = custody(&record);
    let report = project(record.clone(), run.clone()).unwrap();
    assert!(
        report
            .versions
            .iter()
            .find(|v| v.commit == sha)
            .unwrap()
            .configured_checks_passed
    );
    let mut failed = record.evidence[0].clone();
    failed.exit_code = Some(1);
    record.evidence.push(failed);
    let report = project(record.clone(), run.clone()).unwrap();
    assert!(
        !report
            .versions
            .iter()
            .find(|v| v.commit == sha)
            .unwrap()
            .configured_checks_passed
    );
    assert_eq!(report.record.first_passing, Some(sha.clone()));
    assert_eq!(report.record.latest_passing, Some(sha.clone()));
    record.evidence.last_mut().unwrap().exit_code = Some(0);
    record.evidence.last_mut().unwrap().command_sha256 = "4".repeat(64);
    assert!(record.exact_checks_passed(&sha));
    let report = project(record, run).unwrap();
    let version = report.versions.iter().find(|v| v.commit == sha).unwrap();
    assert!(!version.configured_checks_passed && !version.checks[0].definition_matches);
    assert_eq!(version.checks[0].latest_evidence_index, Some(1));
}

#[test]
fn closed_is_not_completion_and_checked_landing_requires_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let mut record = crate::build_execution::tests::record(dir.path());
    let mut run = custody(&record);
    record.phase = Phase::Closed;
    run.phase = build_runs::Phase::Closed;
    run.outcome = Some(build_runs::Outcome::Stopped);
    let report = project(record.clone(), run.clone()).unwrap();
    assert_eq!(report.custody.spendable_ms, 0);
    assert!(!report.required_parts_integrated && !report.landing_receipt_matches);
    run.outcome = Some(build_runs::Outcome::CheckedAndLanded);
    assert!(project(record, run).is_err());
}

#[test]
fn unfinished_next_turn_preserves_last_recorded_checkpoint() {
    let checkpoint = "5".repeat(40);
    let settled = crate::coordinator::Turn {
        id: Uuid::new_v4(),
        prompt: "Previous integration".into(),
        before: "4".repeat(40),
        after: Some(checkpoint.clone()),
        changed: vec![],
        session_id: None,
        outcome: "checkpointed-after-stop".into(),
    };
    let pending = crate::coordinator::Turn {
        id: Uuid::new_v4(),
        prompt: "Next prepared integration".into(),
        before: checkpoint.clone(),
        after: None,
        changed: vec![],
        session_id: None,
        outcome: "prepared".into(),
    };
    assert_eq!(last_checkpoint(&[settled, pending]), Some(checkpoint));
}
