use super::model::*;
use super::store::Store;
use crate::coordinator::DirectoryIdentity;
use uuid::Uuid;

fn request() -> Request {
    Request {
        operation_id: Uuid::new_v4(),
        title: "Build game".into(),
        prompt: "Build the requested game".into(),
        vendor: "codex".into(),
        model: None,
        total_ms: 60_000,
        wrap_ms: 10_000,
        parallel_workers: 2,
        mode: Mode::Goal,
        checks: vec![Check {
            id: "smoke".into(),
            title: "Smoke".into(),
            program: "/usr/bin/true".into(),
            args: vec![],
            timeout_ms: 1_000,
        }],
        automatic_landing: false,
    }
}
fn plan(paths: &[&str]) -> Plan {
    Plan {
        summary: "Required changes".into(),
        outcomes: vec!["Playable".into()],
        parts: paths
            .iter()
            .enumerate()
            .map(|(i, path)| Part {
                id: format!("part{i}"),
                title: "Feature".into(),
                prompt: "Implement the feature and commit it".into(),
                owns: vec![(*path).into()],
                outcomes: vec!["Playable".into()],
            })
            .collect(),
    }
}
pub(super) fn record(root: &std::path::Path) -> Record {
    let identity = DirectoryIdentity::read(root).unwrap();
    let request = request();
    Record {
        version: 1,
        id: request.operation_id,
        revision: 1,
        runtime: Uuid::new_v4(),
        owner: "owner".into(),
        machine_id: "machine".into(),
        conversation: "conversation".into(),
        root: identity.clone(),
        repository: identity,
        origin_head: "1".repeat(40),
        origin_branch: "refs/heads/main".into(),
        request,
        phase: Phase::Working,
        control: Control::None,
        integration_operation: Uuid::new_v4(),
        integration: None,
        intent: None,
        plan: Some(plan(&["src/"])),
        plan_accepted: true,
        tasks: vec![],
        evidence: vec![],
        first_passing: None,
        latest_passing: None,
        landed: None,
        observed_delivery: None,
        landing_repairs: vec![],
        reviewed_commit: None,
        review: None,
        judgments: vec![],
        worked_ms: 0,
        message: "Prepared".into(),
        events: vec![],
        omitted_events: 0,
    }
}
#[test]
fn ownership_rejects_overlap_case_aliases_traversal_and_unicode_aliases() {
    for paths in [
        vec!["src/", "src/game.ts"],
        vec!["src/", "SRC/Game.ts"],
        vec!["src", "src/"],
        vec!["../escape"],
        vec![".git/config"],
        vec!["café.ts"],
        vec!["cafe\u{301}.ts"],
    ] {
        assert!(plan(&paths).validate().is_err(), "{paths:?}");
    }
    let plan = plan(&["src/game.ts", "assets/"]);
    plan.validate().unwrap();
    assert!(!admitted_path(&plan.parts[0], "src/other.ts"));
    assert!(!admitted_path(&plan.parts[1], "assets/../escape"));
    assert!(admitted_path(&plan.parts[1], "assets/player.png"));
}
#[test]
fn exact_check_bundle_does_not_combine_different_commits_or_ignore_latest_failure() {
    let root = tempfile::tempdir().unwrap();
    let mut r = record(root.path());
    r.request.checks.push(Check {
        id: "second".into(),
        ..r.request.checks[0].clone()
    });
    let evidence = Evidence {
        commit: "2".repeat(40),
        check_id: "smoke".into(),
        command_sha256: "3".repeat(64),
        exit_code: Some(0),
        timed_out: false,
        output_sha256: "4".repeat(64),
        output: String::new(),
        omitted_bytes: 0,
        elapsed_ms: 1,
        unchanged: true,
    };
    r.evidence.push(evidence.clone());
    r.evidence.push(Evidence {
        check_id: "second".into(),
        commit: "5".repeat(40),
        ..evidence.clone()
    });
    assert!(!r.exact_checks_passed(&evidence.commit));
    r.evidence.push(Evidence {
        check_id: "second".into(),
        ..evidence.clone()
    });
    assert!(r.exact_checks_passed(&evidence.commit));
    r.evidence.push(Evidence {
        exit_code: Some(1),
        ..evidence.clone()
    });
    assert!(!r.exact_checks_passed(&evidence.commit));
}
#[test]
fn worker_admission_stops_at_wrap_cutoff_and_immediately_on_stop() {
    let root = tempfile::tempdir().unwrap();
    let mut r = record(root.path());
    assert!(r.may_start_worker());
    r.worked_ms = 50_000;
    assert!(!r.may_start_worker());
    r.worked_ms = 0;
    r.control = Control::Stop;
    assert!(!r.may_start_worker());
}
#[test]
fn durable_cas_and_runtime_lock_preserve_newer_stop_decisions() {
    let root = tempfile::tempdir().unwrap();
    let authority = root.path().join("private");
    let store = Store::open(&authority).unwrap();
    let r = record(root.path());
    store.save(&r, None).unwrap();
    assert!(Store::open(&authority).is_err());
    let mut stopped = r.clone();
    stopped.control = Control::Stop;
    stopped.event("Stop requested").unwrap();
    store.save(&stopped, Some(r.revision)).unwrap();
    let mut stale = r.clone();
    stale.event("Late completion").unwrap();
    assert!(store.save(&stale, Some(r.revision)).is_err());
    assert_eq!(store.read(r.id).unwrap().control, Control::Stop);
    let clone = store.clone();
    drop(store);
    assert!(Store::open(&authority).is_err());
    drop(clone);
    assert_eq!(
        Store::open(&authority).unwrap().read(r.id).unwrap().control,
        Control::Stop
    );
}

#[cfg(unix)]
#[tokio::test]
async fn argv_checks_record_real_exit_timeout_output_and_tracked_mutation() {
    use std::sync::{atomic::AtomicBool, Arc};
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = cadre_process::command("git")
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Build Test"]);
    git(&["config", "user.email", "build@example.test"]);
    std::fs::write(dir.path().join("game.txt"), "base").unwrap();
    git(&["add", "game.txt"]);
    git(&[
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-m",
        "base",
    ]);
    let commit = git(&["rev-parse", "HEAD"]);
    let check = Check {
        id: "smoke".into(),
        title: "Explicit owner check".into(),
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "printf checked; exit 7".into()],
        timeout_ms: 1_000,
    };
    let result = super::checks::run(
        dir.path(),
        &commit,
        &check,
        Duration::from_secs(5),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert_eq!(result.exit_code, Some(7));
    assert_eq!(result.output, "checked");
    assert!(!result.passed());
    let descendant = Check {
        args: vec![
            "-c".into(),
            "sleep 30 >/dev/null 2>&1 & echo $! > child.pid; exit 0".into(),
        ],
        ..check.clone()
    };
    let descendant_result = super::checks::run(
        dir.path(),
        &commit,
        &descendant,
        Duration::from_secs(5),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert!(descendant_result.passed());
    let child_pid = std::fs::read_to_string(dir.path().join("child.pid")).unwrap();
    let observation = cadre_process::command("/bin/ps")
        .args(["-p", child_pid.trim(), "-o", "stat="])
        .output()
        .unwrap();
    assert!(
        !observation.status.success()
            || String::from_utf8_lossy(&observation.stdout)
                .trim()
                .starts_with('Z'),
        "a pipe-less child remained alive after its leader exited"
    );
    std::fs::remove_file(dir.path().join("child.pid")).unwrap();
    let mutation = Check {
        args: vec!["-c".into(), "printf changed > game.txt".into()],
        ..check.clone()
    };
    let result = super::checks::run(
        dir.path(),
        &commit,
        &mutation,
        Duration::from_secs(5),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert!(!result.unchanged);
    git(&["checkout", "--", "game.txt"]);
    let hidden_mutation = Check {
        args: vec![
            "-c".into(),
            "git update-index --assume-unchanged game.txt; printf hidden > game.txt".into(),
        ],
        ..check.clone()
    };
    let result = super::checks::run(
        dir.path(),
        &commit,
        &hidden_mutation,
        Duration::from_secs(5),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert!(
        !result.unchanged,
        "index flags hid changed tracked bytes from command evidence"
    );
    git(&["update-index", "--no-assume-unchanged", "game.txt"]);
    assert!(!result.passed());
    std::fs::write(dir.path().join("game.txt"), "base").unwrap();
    let timeout = Check {
        args: vec!["-c".into(), "sleep 10 & wait".into()],
        timeout_ms: 100,
        ..check
    };
    let started = std::time::Instant::now();
    let result = super::checks::run(
        dir.path(),
        &commit,
        &timeout,
        Duration::from_secs(5),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert!(result.timed_out);
    assert!(!result.passed());
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[cfg(windows)]
#[tokio::test]
async fn argv_checks_record_real_exit_timeout_output_and_tracked_mutation_windows() {
    use std::sync::{atomic::AtomicBool, Arc};
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = cadre_process::command("git")
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Build Test"]);
    git(&["config", "user.email", "build@example.test"]);
    std::fs::write(dir.path().join("game.txt"), "base").unwrap();
    git(&["add", "game.txt"]);
    git(&[
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-m",
        "base",
    ]);
    let commit = git(&["rev-parse", "HEAD"]);
    let check = Check {
        id: "smoke".into(),
        title: "Explicit owner check".into(),
        program: "powershell".into(),
        args: vec![
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            "[Console]::Write('checked'); exit 7".into(),
        ],
        timeout_ms: 5_000,
    };
    let result = super::checks::run(
        dir.path(),
        &commit,
        &check,
        Duration::from_secs(15),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert_eq!(result.exit_code, Some(7));
    assert_eq!(result.output, "checked");
    assert!(!result.passed());

    let descendant = Check {
        args: vec![
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            "$p = Start-Process -FilePath 'powershell' -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 30' -WindowStyle Hidden -PassThru; Set-Content -Path child.pid -Value $p.Id -NoNewline; exit 0".into(),
        ],
        ..check.clone()
    };
    let descendant_result = super::checks::run(
        dir.path(),
        &commit,
        &descendant,
        Duration::from_secs(15),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert!(descendant_result.passed());
    let child_pid = std::fs::read_to_string(dir.path().join("child.pid"))
        .unwrap()
        .trim()
        .to_owned();
    let probe = cadre_process::command("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("if (Get-Process -Id {child_pid} -ErrorAction SilentlyContinue) {{ exit 1 }} else {{ exit 0 }}"),
        ])
        .status()
        .unwrap();
    assert!(
        probe.success(),
        "a detached grandchild {child_pid} remained alive after its check leader exited"
    );
    std::fs::remove_file(dir.path().join("child.pid")).unwrap();

    let mutation = Check {
        args: vec![
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            "Set-Content -Path game.txt -Value 'changed' -NoNewline".into(),
        ],
        ..check.clone()
    };
    let result = super::checks::run(
        dir.path(),
        &commit,
        &mutation,
        Duration::from_secs(15),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert!(!result.unchanged);
    git(&["checkout", "--", "game.txt"]);

    let hidden_mutation = Check {
        args: vec![
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            "git update-index --assume-unchanged game.txt; Set-Content -Path game.txt -Value 'hidden' -NoNewline".into(),
        ],
        ..check.clone()
    };
    let result = super::checks::run(
        dir.path(),
        &commit,
        &hidden_mutation,
        Duration::from_secs(15),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert!(
        !result.unchanged,
        "index flags hid changed tracked bytes from command evidence"
    );
    git(&["update-index", "--no-assume-unchanged", "game.txt"]);
    assert!(!result.passed());
    std::fs::write(dir.path().join("game.txt"), "base").unwrap();

    let timeout = Check {
        args: vec![
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            "Start-Sleep -Seconds 10".into(),
        ],
        timeout_ms: 300,
        ..check
    };
    let started = std::time::Instant::now();
    let result = super::checks::run(
        dir.path(),
        &commit,
        &timeout,
        Duration::from_secs(15),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert!(result.timed_out);
    assert!(!result.passed());
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn authority_replacement_and_linked_records_do_not_reuse_the_old_runtime_lock() {
    let root = tempfile::tempdir().unwrap();
    let authority = root.path().join("authority");
    let store = Store::open(&authority).unwrap();
    let r = record(root.path());
    store.save(&r, None).unwrap();
    let original = authority.join(format!("{}.json", r.id));
    let alias = root.path().join("linked.json");
    std::fs::hard_link(&original, &alias).unwrap();
    assert!(store.read(r.id).is_err());
    std::fs::remove_file(&alias).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        std::fs::rename(&authority, root.path().join("retained-authority")).unwrap();
        std::fs::create_dir(&authority).unwrap();
        assert!(store.read(r.id).is_err());
        assert!(store.save(&r, None).is_err());
        std::fs::remove_dir(&authority).unwrap();
        symlink(root.path().join("retained-authority"), &authority).unwrap();
        assert!(store.list().is_err());
        assert!(Store::open(&authority).is_err());
    }
    #[cfg(windows)]
    {
        // NTFS refuses renaming a directory while runtime.lock is open inside it.
        // Drop the live handle, relocate the authority directory, and confirm a
        // directory junction at the authority path is refused on open.
        drop(store);
        let retained = root.path().join("retained-authority");
        std::fs::rename(&authority, &retained).unwrap();
        let status = cadre_process::command("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                authority.to_str().unwrap(),
                retained.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(Store::open(&authority).is_err());
    }
}
