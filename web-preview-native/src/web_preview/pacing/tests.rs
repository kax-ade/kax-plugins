use super::*;
use std::fs::File;
fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("data")).unwrap();
    std::fs::write(root.path().join("project.godot"),"config_version=5\n[application]\nconfig/name=\"Pacing fixture\"\n[autoload]\nPace=\"*res://pace.gd\"\n[rendering]\nrenderer/rendering_method=\"gl_compatibility\"\n").unwrap();
    std::fs::write(root.path().join("data/pace.json"),r#"{"moments":{"first":{"name":"First milestone","seconds":2},"lap":{"seconds":1,"from":"round"},"missing":{"minutes":1},"untimed":{"name":"No authored target"}}}"#).unwrap();
    std::fs::write(
        root.path().join("pace.gd"),
        "extends Node\nvar marks = {}\nvar step = 0.0\nfunc reset():\n    marks = {}\n",
    )
    .unwrap();
    std::fs::write(root.path().join("pace_bot.gd"),"extends Node\nsignal finished\nvar player = \"normal\"\nvar seed = 0\nvar ticks = 0\nfunc _ready():\n    if FileAccess.file_exists(\"res://profile-write.txt\") or seed != 123:\n        get_tree().quit(2)\n        return\n    var marker = FileAccess.open(\"res://profile-write.txt\", FileAccess.WRITE)\n    marker.store_string(player)\n    marker.close()\nfunc _process(_delta):\n    ticks += 1\n    var cap = {\"busy\": 60, \"normal\": 120, \"casual\": 240}[player]\n    if ticks >= cap:\n        var pace = get_node(\"/root/Pace\")\n        pace.marks = {\"first\": {\"at\": ticks / 60.0, \"round\": 0.5}, \"lap\": {\"at\": ticks / 60.0, \"round\": 1.0}, \"untimed\": {\"at\": 1.0}}\n        finished.emit()\n").unwrap();
    root
}
fn capture(root: &Path) -> Capture {
    Capture::project(&File::open(root).unwrap(), ".", &AtomicBool::new(false)).unwrap()
}
#[test]
fn parses_targets_and_compares_start_round_missing_and_untimed() {
    let root = fixture();
    let capture = capture(root.path());
    let targets = targets(&capture).unwrap();
    let answer=report(b"CADRE_PACE_RESULT {\"profile\":\"normal\",\"capped\":false,\"frames\":120,\"marks\":{\"first\":{\"at\":2,\"round\":0.5},\"lap\":{\"at\":2,\"round\":1},\"untimed\":{\"at\":1}}}\n","normal",&targets).unwrap();
    let outcomes = answer["moments"].as_array().unwrap();
    let get = |id: &str| outcomes.iter().find(|v| v["id"] == id).unwrap();
    assert_eq!(get("first")["verdict"], "met");
    assert_eq!(get("lap")["observedSeconds"], 1.0);
    assert_eq!(get("missing")["verdict"], "unreached");
    assert_eq!(get("untimed")["verdict"], "unknown");
    let empty = report(
        b"CADRE_PACE_RESULT {\"profile\":\"normal\",\"capped\":true,\"frames\":36000,\"marks\":{}}",
        "normal",
        &targets,
    )
    .unwrap();
    assert_eq!(
        empty["moments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "untimed")
            .unwrap()["verdict"],
        "unknown"
    );
    assert!(report(b"no outcome", "normal", &targets).is_err());
    let spoof =
        b"CADRE_PACE_RESULT {\"profile\":\"normal\",\"capped\":true,\"frames\":36001,\"marks\":{}}";
    assert!(report(spoof, "normal", &targets).is_err());
}
#[test]
fn copied_project_is_frozen_and_confined() {
    let root = fixture();
    let captured = capture(root.path());
    let revision = captured.info().revision.clone();
    std::fs::write(root.path().join("pace_bot.gd"), "changed source").unwrap();
    let copied = tempfile::tempdir().unwrap();
    captured
        .materialize(copied.path(), &AtomicBool::new(false))
        .unwrap();
    assert!(std::fs::read_to_string(copied.path().join("pace_bot.gd"))
        .unwrap()
        .contains("finished.emit()"));
    assert_ne!(capture(root.path()).info().revision, revision);
    let outside = tempfile::NamedTempFile::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("outside.gd")).unwrap();
    assert!(Capture::project(
        &File::open(root.path()).unwrap(),
        ".",
        &AtomicBool::new(false)
    )
    .is_err());
}
#[test]
fn malformed_targets_fail_and_fallback_location_works() {
    let root = fixture();
    std::fs::write(
        root.path().join("data/pace.json"),
        r#"{"moments":{"invalid-id":{"seconds":1}}}"#,
    )
    .unwrap();
    assert!(targets(&capture(root.path())).is_err());
    std::fs::remove_file(root.path().join("data/pace.json")).unwrap();
    std::fs::create_dir_all(root.path().join("public/data")).unwrap();
    std::fs::write(
        root.path().join("public/data/pace.json"),
        r#"{"moments":{"valid":{"minutes":2,"from":"round"}}}"#,
    )
    .unwrap();
    let parsed = targets(&capture(root.path())).unwrap();
    assert_eq!(parsed.file, "public/data/pace.json");
    assert_eq!(parsed.moments[0].seconds, Some(120.));
}

#[test]
fn invalid_target_times_are_unknown_and_valid_minutes_can_supply_the_target() {
    let root = fixture();
    std::fs::write(root.path().join("data/pace.json"), r#"{"moments":{"invalid":{"seconds":-2},"fallback":{"seconds":"bad","minutes":2},"oversized":{"seconds":21601}}}"#).unwrap();
    let parsed = targets(&capture(root.path())).unwrap();
    let get = |id: &str| parsed.moments.iter().find(|m| m.id == id).unwrap();
    assert_eq!(get("invalid").seconds, None);
    assert_eq!(get("oversized").seconds, None);
    assert_eq!(get("fallback").seconds, Some(120.));
    let answer = report(b"CADRE_PACE_RESULT {\"profile\":\"normal\",\"capped\":false,\"frames\":120,\"marks\":{\"invalid\":{\"at\":2}}}", "normal", &parsed).unwrap();
    assert_eq!(
        answer["moments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "invalid")
            .unwrap()["verdict"],
        "unknown"
    );
}

#[test]
fn invalid_name_and_origin_types_are_refused_instead_of_defaulted() {
    let root = fixture();
    for moment in [
        r#"{"name":42,"seconds":1}"#,
        r#"{"from":false,"seconds":1}"#,
    ] {
        std::fs::write(
            root.path().join("data/pace.json"),
            format!("{{\"moments\":{{\"first\":{moment}}}}}"),
        )
        .unwrap();
        assert!(targets(&capture(root.path())).is_err());
    }
}
#[tokio::test]
async fn output_is_bounded_even_without_newlines() {
    let stream = vec![b'x'; MAX_OUTPUT + 1];
    assert!(read_bounded(stream.as_slice()).await.is_err());
}
#[tokio::test]
#[ignore = "requires official Godot 4.7 editor; set CADRE_GODOT_PACE_TEST_BIN and run explicitly"]
async fn official_godot_executes_each_profile_from_the_frozen_copy() {
    let engine = std::path::PathBuf::from(
        std::env::var("CADRE_GODOT_PACE_TEST_BIN")
            .expect("official Godot fixture binary is required"),
    );
    let version = cadre_process::command(&engine)
        .args(["--headless", "--version"])
        .output()
        .unwrap();
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).starts_with("4.7."));
    let root = fixture();
    let captured = capture(root.path());
    let authored = targets(&captured).unwrap();
    let before = std::fs::read(root.path().join("project.godot")).unwrap();
    let version = String::from_utf8(version.stdout).unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(60),
        execute_with_engine(
            captured,
            authored,
            Arc::new(AtomicBool::new(false)),
            Arc::new(tokio::sync::Semaphore::new(2)),
            &engine,
            version.trim(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    for (profile, seconds, verdict) in [
        ("busy", 1., "early"),
        ("normal", 2., "met"),
        ("casual", 4., "late"),
    ] {
        let value = result["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["profile"] == profile)
            .unwrap();
        let moment = value["moments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "first")
            .unwrap();
        assert_eq!(moment["observedSeconds"], seconds);
        assert_eq!(moment["verdict"], verdict);
        eprintln!("{profile}: {value}");
    }
    assert_eq!(
        std::fs::read(root.path().join("project.godot")).unwrap(),
        before
    );
    assert!(!root.path().join(".godot").exists());
    assert!(!root.path().join("cadre_runner.gd").exists());
}

#[tokio::test]
#[ignore = "requires official Godot 4.7 editor; set CADRE_GODOT_PACE_TEST_BIN and run explicitly"]
async fn official_godot_includes_the_bot_tick_at_the_simulation_cap() {
    let engine = std::path::PathBuf::from(
        std::env::var("CADRE_GODOT_PACE_TEST_BIN")
            .expect("official Godot fixture binary is required"),
    );
    let root = fixture();
    std::fs::write(
        root.path().join("data/pace.json"),
        r#"{"moments":{"last":{"seconds":600}}}"#,
    )
    .unwrap();
    std::fs::write(root.path().join("pace_bot.gd"), "extends Node\nsignal finished\nvar player = \"normal\"\nvar seed = 0\nvar ticks = 0\nfunc _process(_delta):\n    ticks += 1\n    if ticks == 36000:\n        get_node(\"/root/Pace\").marks = {\"last\": {\"at\": ticks / 60.0}}\n        if player != \"casual\":\n            finished.emit()\n").unwrap();
    let captured = capture(root.path());
    let authored = targets(&captured).unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(60),
        execute_with_engine(
            captured,
            authored,
            Arc::new(AtomicBool::new(false)),
            Arc::new(tokio::sync::Semaphore::new(2)),
            &engine,
            "4.7.2.stable.official.fixture",
        ),
    )
    .await
    .unwrap()
    .unwrap();
    for profile in result["profiles"].as_array().unwrap() {
        assert_eq!(profile["frames"], 36000);
        assert_eq!(profile["capped"], profile["profile"] == "casual");
        assert_eq!(profile["moments"][0]["observedSeconds"], 600.0);
        assert_eq!(profile["moments"][0]["verdict"], "met");
    }
}

fn executable(root: &Path, name: &str, script: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join(name);
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}
// Leave room for fork, exec, and process reaping under the parallel native suite.
// The descendant sleeps much longer, so its natural exit cannot satisfy the test.
const SUPERVISOR_TEST_TIMEOUT: Duration = Duration::from_secs(15);

#[tokio::test]
async fn supervisor_kills_remaining_group_after_leader_exit() {
    let temp = tempfile::tempdir().unwrap();
    let shell = executable(
        temp.path(),
        "child.sh",
        "#!/bin/sh\n/bin/sleep 60 &\necho $!\nexit 0\n",
    );
    let output = tokio::time::timeout(
        SUPERVISOR_TEST_TIMEOUT,
        command(&shell, temp.path(), temp.path(), &[]),
    )
    .await
    .expect("leader exit and descendant pipe closure timed out")
    .expect("supervisor failed to collect output from the exited leader");
    let pid = std::str::from_utf8(&output)
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    // The leader has been observed and its group killed before wait/reap.
    let mut gone = false;
    for _ in 0..50 {
        let status = cadre_process::command("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "stat="])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&status.stdout);
        if !status.status.success() || state.trim().starts_with('Z') {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(gone, "descendant remained alive");
}

#[tokio::test]
async fn supervisor_refuses_output_flood() {
    let temp = tempfile::tempdir().unwrap();
    let flood = executable(
        temp.path(),
        "flood.sh",
        "#!/bin/sh\nexec /usr/bin/yes output\n",
    );
    let error = tokio::time::timeout(
        SUPERVISOR_TEST_TIMEOUT,
        command(&flood, temp.path(), temp.path(), &[]),
    )
    .await
    .expect("supervisor timed out while draining the output flood")
    .expect_err("supervisor accepted the output flood");
    assert_eq!(error.message, "Godot failed or exceeded its output limit.");
}
#[tokio::test]
async fn dropping_an_execution_future_stops_its_managed_group() {
    let temp = tempfile::tempdir().unwrap();
    let shell = executable(
        temp.path(),
        "sleeper.sh",
        "#!/bin/sh\necho $$ > leader.pid\nsleep 60\n",
    );
    let project = temp.path().to_owned();
    let execution = tokio::spawn(async move { command(&shell, &project, &project, &[]).await });
    // Cancel only once the shell actually started. A fixed startup delay tests
    // host scheduling rather than dropping custody of a live managed child.
    let pid = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(pid) = std::fs::read_to_string(temp.path().join("leader.pid")) {
                if !pid.trim().is_empty() {
                    break pid;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("managed fixture did not start");
    execution.abort();
    assert!(execution.await.unwrap_err().is_cancelled());
    let mut gone = false;
    for _ in 0..50 {
        let status = cadre_process::command("/bin/ps")
            .args(["-p", pid.trim(), "-o", "stat="])
            .output()
            .unwrap();
        if !status.status.success() {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(gone, "cancelled leader remained alive");
}
