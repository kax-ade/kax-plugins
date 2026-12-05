//! Own the leader until group cleanup and observed exit; keep output memory bounded.
use std::{
    fs::File,
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use tokio::io::{AsyncRead, AsyncReadExt};

use super::plan::Plan;

const OUTPUT_LIMIT: usize = 64 * 1024;

#[derive(Default)]
pub(crate) struct Output {
    bytes: Vec<u8>,
    truncated: bool,
}
impl Output {
    fn append(&mut self, bytes: &[u8]) {
        let remaining = OUTPUT_LIMIT.saturating_sub(self.bytes.len());
        self.bytes
            .extend_from_slice(&bytes[..bytes.len().min(remaining)]);
        self.truncated |= bytes.len() > remaining;
    }
    pub(crate) fn snapshot(&self) -> serde_json::Value {
        let mut text = String::from_utf8_lossy(&self.bytes).into_owned();
        let expanded = text.len() > OUTPUT_LIMIT;
        if expanded {
            let mut end = OUTPUT_LIMIT;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        serde_json::json!({"text":text,"truncated":self.truncated || expanded})
    }
}

pub(crate) struct Exit {
    pub status: std::process::ExitStatus,
    pub cancelled: bool,
    pub timed_out: bool,
}

/// Cancellation of this future also kills the owned group. The caller must run
/// it in its retained worker, never as a disposable request/RPC future.
pub(crate) async fn run(
    root: &File,
    plan: &Plan,
    cancelled: Arc<AtomicBool>,
    output: Arc<Mutex<Output>>,
    exit_observed: Arc<AtomicBool>,
    timeout: Duration,
) -> io::Result<Exit> {
    let home = tempfile::Builder::new()
        .prefix("cadre-preview-build-home-")
        .tempdir()?;
    let mut command = cadre_process::tokio_command_in_directory(&plan.executable, root)?;
    command
        .args(plan.manager.args())
        .env_clear()
        .env("PATH", &plan.path)
        .env("HOME", home.path())
        .env("TMPDIR", home.path())
        .env("CI", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    {
        let system_root = std::env::var_os("SYSTEMROOT")
            .unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
        let system_drive =
            std::env::var_os("SystemDrive").unwrap_or_else(|| std::ffi::OsString::from("C:"));
        command
            .env("SYSTEMROOT", &system_root)
            .env("WINDIR", &system_root)
            .env("SystemDrive", system_drive)
            .env("USERPROFILE", home.path())
            .env("TEMP", home.path())
            .env("TMP", home.path())
            .env("APPDATA", home.path())
            .env("LOCALAPPDATA", home.path())
            .creation_flags(0x0800_0000);
    }
    if cancelled.load(Ordering::SeqCst) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Build cancelled before launch",
        ));
    }
    let mut child = crate::godot_play::runtime::OwnedChild::spawn(command)?;
    exit_observed.store(false, Ordering::SeqCst);
    let stdout = child
        .take_stdout()
        .ok_or_else(|| io::Error::other("Missing stdout pipe"))?;
    let stderr = child
        .take_stderr()
        .ok_or_else(|| io::Error::other("Missing stderr pipe"))?;
    let mut readers = tokio::task::JoinSet::new();
    readers.spawn(drain(stdout, output.clone()));
    readers.spawn(drain(stderr, output));
    let deadline = tokio::time::Instant::now() + timeout;
    let mut ticks = tokio::time::interval(Duration::from_millis(50));
    let mut timed_out = false;
    let mut was_cancelled = false;
    let status = loop {
        tokio::select! {
            biased;
            _ = ticks.tick() => {
                was_cancelled = cancelled.load(Ordering::SeqCst);
                timed_out = tokio::time::Instant::now() >= deadline;
                if was_cancelled || timed_out {
                    child.kill_group();
                    // Retain the owner and caller's fence until the leader is
                    // actually reaped; a kill request is not exit evidence.
                    break child.wait().await?;
                }
            }
            status = child.wait() => break status?,
        }
    };
    exit_observed.store(true, Ordering::SeqCst);
    // Normal group cleanup happens before wait() reaps the leader. A detached
    // descendant can still hold a pipe: it must not keep this worker alive.
    let finish = async { while readers.join_next().await.is_some() {} };
    if tokio::time::timeout(Duration::from_secs(1), finish)
        .await
        .is_err()
    {
        readers.abort_all();
        while readers.join_next().await.is_some() {}
    }
    Ok(Exit {
        status,
        cancelled: was_cancelled || cancelled.load(Ordering::SeqCst),
        timed_out,
    })
}

async fn drain(mut reader: impl AsyncRead + Unpin, output: Arc<Mutex<Output>>) {
    let mut buffer = [0; 8192];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(count) => output.lock().unwrap().append(&buffer[..count]),
        }
    }
}

#[cfg(test)]
mod common_tests {
    use super::*;

    #[test]
    fn malformed_utf8_cannot_expand_the_public_diagnostic_budget() {
        let mut output = Output::default();
        output.append(&vec![0xff; OUTPUT_LIMIT]);
        let value = output.snapshot();
        assert!(value["text"].as_str().unwrap().len() <= OUTPUT_LIMIT);
        assert_eq!(value["truncated"], true);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fixture(script: &str) -> (tempfile::TempDir, File, Plan) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("package.json"),
            r#"{"scripts":{"build":"fixture"}}"#,
        )
        .unwrap();
        let tool = directory.path().join("npm");
        std::fs::write(&tool, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(tool, std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = File::open(directory.path()).unwrap();
        let plan =
            Plan::inspect(&root, "dist", "index.html", directory.path().as_os_str()).unwrap();
        (directory, root, plan)
    }
    #[tokio::test]
    async fn uses_pinned_cwd_fixed_args_and_filtered_environment() {
        let (directory, root, _) = fixture(
            "/bin/pwd > cwd; /usr/bin/printf '%s\\n' \"$@\" > args; /usr/bin/env > env; exit 0",
        );
        let tools = tempfile::tempdir().unwrap();
        std::fs::copy(directory.path().join("npm"), tools.path().join("npm")).unwrap();
        let plan = Plan::inspect(&root, "dist", "index.html", tools.path().as_os_str()).unwrap();
        // The root can be renamed after inspection: the child still enters the
        // retained object instead of an attacker-created replacement pathname.
        let moved = directory.path().with_extension("moved");
        std::fs::rename(directory.path(), &moved).unwrap();
        std::fs::create_dir(directory.path()).unwrap();
        let result = run(
            &root,
            &plan,
            Arc::new(AtomicBool::new(false)),
            Arc::default(),
            Arc::new(AtomicBool::new(true)),
            Duration::from_secs(5),
        )
        .await;
        assert!(!directory.path().join("cwd").exists());
        let cwd = std::fs::read_to_string(moved.join("cwd")).unwrap();
        let expected = moved.canonicalize().unwrap();
        std::fs::remove_dir(directory.path()).unwrap();
        std::fs::rename(&moved, directory.path()).unwrap();
        let result = result.unwrap();
        assert!(result.status.success());
        assert_eq!(
            std::fs::read_to_string(directory.path().join("args")).unwrap(),
            "run\nbuild\n"
        );
        let environment = std::fs::read_to_string(directory.path().join("env")).unwrap();
        assert!(!environment.contains("NODE_OPTIONS="));
        assert!(environment.contains("CI=1"));
        assert_eq!(cwd.trim(), expected.to_str().unwrap());
    }
    #[tokio::test]
    async fn drains_noisy_stdout_and_stderr_with_one_shared_byte_budget() {
        let (_directory, root, plan) = fixture("i=0; while [ $i -lt 9000 ]; do echo abcdefghijklmnop; echo stderr-abcdefghijklmnop >&2; i=$((i + 1)); done; exit 12");
        let output = Arc::new(Mutex::new(Output::default()));
        let result = run(
            &root,
            &plan,
            Arc::new(AtomicBool::new(false)),
            output.clone(),
            Arc::new(AtomicBool::new(true)),
            Duration::from_secs(10),
        )
        .await
        .unwrap();
        assert_eq!(result.status.code(), Some(12));
        let output = output.lock().unwrap();
        assert_eq!(output.bytes.len(), OUTPUT_LIMIT);
        assert!(output.truncated);
    }
    #[tokio::test]
    async fn cancellation_and_timeout_reap_the_group_without_a_late_write() {
        for timeout in [true, false] {
            let (directory, root, plan) =
                fixture("(/bin/sleep 1; echo late > late) & /bin/sleep 30");
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = cancel.clone();
            let worker = tokio::spawn(async move {
                run(
                    &root,
                    &plan,
                    worker_cancel,
                    Arc::default(),
                    Arc::new(AtomicBool::new(true)),
                    if timeout {
                        Duration::from_millis(100)
                    } else {
                        Duration::from_secs(5)
                    },
                )
                .await
            });
            if !timeout {
                tokio::time::sleep(Duration::from_millis(100)).await;
                cancel.store(true, Ordering::SeqCst);
            }
            let result = worker.await.unwrap().unwrap();
            assert_eq!(result.timed_out, timeout);
            assert_eq!(result.cancelled, !timeout);
            assert!(!result.status.success());
            tokio::time::sleep(Duration::from_millis(1100)).await;
            assert!(!directory.path().join("late").exists());
        }
    }
}
