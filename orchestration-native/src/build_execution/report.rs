//! Observed durable facts. This reader never dispatches work or authorizes spending.
use super::model::{Phase, Record, Result, TaskPhase};
use super::router::{Router, Services};
use crate::build_runs::{self, Run};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::Ordering;
use uuid::Uuid;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Report {
    version: u32,
    source: &'static str,
    record: Record,
    custody: Custody,
    versions: Vec<Version>,
    required_parts_integrated: bool,
    integration_checkpoint: Option<String>,
    landing_receipt_matches: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Custody {
    id: Uuid,
    generation: u64,
    revision: u64,
    runtime_owner: Uuid,
    phase: build_runs::Phase,
    outcome: Option<build_runs::Outcome>,
    wait_reason: Option<build_runs::WaitReason>,
    clock: build_runs::ClockState,
    spendable_ms: u64,
    wrap_requested: bool,
    omitted_events: u64,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Version {
    commit: String,
    configured_checks_passed: bool,
    checks: Vec<CheckFact>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CheckFact {
    check_id: String,
    command_sha256: String,
    latest_evidence_index: Option<usize>,
    definition_matches: bool,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn join(record: &Record, run: &Run) -> Result<()> {
    let digest = hex(&Sha256::digest(
        serde_json::to_vec(&record.request).map_err(|e| e.to_string())?,
    ));
    if run.admission.operation_id != record.id
        || run.admission.purpose != build_runs::Purpose::Build
        || run.admission.owner != record.owner
        || run.admission.conversation_session_id != record.conversation
        || Path::new(&run.admission.project_root) != record.root.canonical
        || Path::new(&run.canonical_root) != record.root.canonical
        || run.admission.snapshot_sha256 != digest
        || run.admission.limits != record.request.limits()
        || run.runtime_owner != record.runtime
    {
        return Err(
            "Native execution and custody identities do not match. No result was inferred.".into(),
        );
    }
    if run.clock.worked_ms != record.worked_ms
        || (run.phase == build_runs::Phase::Closed) != (record.phase == Phase::Closed)
        || (record.phase == Phase::Paused && run.phase != build_runs::Phase::Paused)
        || (record.phase == Phase::RecoveryRequired
            && run.phase != build_runs::Phase::RecoveryRequired)
    {
        return Err(
            "Native execution is publishing a transition. Refresh its observed facts.".into(),
        );
    }
    Ok(())
}

fn last_checkpoint(turns: &[crate::coordinator::Turn]) -> Option<String> {
    turns.iter().rev().find_map(|turn| turn.after.clone())
}

fn project(record: Record, run: Run) -> Result<Report> {
    record.validate()?;
    join(&record, &run)?;
    let integration_checkpoint = record
        .integration
        .as_ref()
        .and_then(|thread| last_checkpoint(&thread.turns));
    let mut commits = record
        .evidence
        .iter()
        .map(|e| e.commit.clone())
        .collect::<BTreeSet<_>>();
    commits.insert(record.origin_head.clone());
    commits.extend(integration_checkpoint.iter().cloned());
    commits.extend(record.first_passing.iter().cloned());
    commits.extend(record.latest_passing.iter().cloned());
    commits.extend(record.landed.iter().cloned());
    let definitions = record
        .request
        .checks
        .iter()
        .map(|check| {
            serde_json::to_vec(check)
                .map(|bytes| hex(&Sha256::digest(bytes)))
                .map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>>>()?;
    let versions = commits
        .into_iter()
        .map(|commit| {
            let checks = record
                .request
                .checks
                .iter()
                .zip(&definitions)
                .map(|(check, digest)| {
                    let found = record
                        .evidence
                        .iter()
                        .enumerate()
                        .rev()
                        .find(|(_, e)| e.commit == commit && e.check_id == check.id);
                    CheckFact {
                        check_id: check.id.clone(),
                        command_sha256: digest.clone(),
                        latest_evidence_index: found.map(|(index, _)| index),
                        definition_matches: found
                            .is_some_and(|(_, evidence)| evidence.command_sha256 == *digest),
                    }
                })
                .collect::<Vec<_>>();
            let configured_checks_passed = record.exact_checks_passed(&commit)
                && checks.iter().all(|check| check.definition_matches);
            Version {
                commit,
                configured_checks_passed,
                checks,
            }
        })
        .collect::<Vec<_>>();
    let landing_receipt_matches = record.landed.as_ref().is_some_and(|landed| {
        record
            .integration
            .as_ref()
            .and_then(|thread| thread.landing.as_ref())
            .is_some_and(|receipt| {
                receipt.applied
                    && receipt.source == *landed
                    && receipt.destination == record.origin_head
                    && receipt.destination_branch == record.origin_branch
            })
    });
    let required_parts_integrated =
        record.plan_accepted && super::scheduler::required_integrated(&record);
    if run.outcome == Some(build_runs::Outcome::CheckedAndLanded)
        && (!landing_receipt_matches
            || !required_parts_integrated
            || record.tasks.iter().any(|task| {
                matches!(
                    task.phase,
                    TaskPhase::Prepared
                        | TaskPhase::Dispatching
                        | TaskPhase::Running
                        | TaskPhase::Settling
                        | TaskPhase::Uncertain
                )
            })
            || !record.review.as_ref().is_some_and(|review| review.complete)
            || record.reviewed_commit != record.landed
            || !versions.iter().any(|version| {
                Some(&version.commit) == record.landed.as_ref() && version.configured_checks_passed
            }))
    {
        return Err(
            "The completed custody outcome lacks matching settled execution/check/landing facts."
                .into(),
        );
    }
    Ok(Report {
        version: 1,
        source: "native-execution",
        required_parts_integrated,
        integration_checkpoint,
        landing_receipt_matches,
        versions,
        custody: Custody {
            id: run.id,
            generation: run.generation,
            revision: run.revision,
            runtime_owner: run.runtime_owner,
            phase: run.phase,
            outcome: run.outcome,
            wait_reason: run.wait_reason.clone(),
            clock: run.clock.clone(),
            spendable_ms: run.spendable_ms(),
            wrap_requested: run.wrap_requested,
            omitted_events: run.omitted_events,
        },
        record,
    })
}

impl Router {
    pub(super) fn report(
        &self,
        services: &Services,
        id: Uuid,
        root: &Path,
        owner: &str,
        machine: &str,
        generation: u64,
    ) -> Result<serde_json::Value> {
        for _ in 0..3 {
            let record = services.store.read(id)?;
            if record.root.canonical != root
                || record.owner != owner
                || record.machine_id != machine
            {
                return Err("This native run belongs to another project, owner or machine.".into());
            }
            record.root.check()?;
            record.repository.check()?;
            let run = self.custody(services, &record)?;
            let revision = record.revision;
            let runtime = record.runtime;
            let fence = run.fence();
            let report = project(record, run)?;
            let after = services.store.read(id)?;
            let custody_after = self.custody(services, &after)?;
            if after.revision != revision
                || after.runtime != runtime
                || custody_after.fence() != fence
            {
                continue;
            }
            if !self.0.enabled.load(Ordering::SeqCst)
                || self.0.generation.load(Ordering::SeqCst) != generation
            {
                return Err("Game Build changed while reading native facts.".into());
            }
            return serde_json::to_value(report).map_err(|e| e.to_string());
        }
        Err(
            "Native execution changed during observation. Refresh to read a consistent result."
                .into(),
        )
    }
}

#[cfg(test)]
mod tests;
