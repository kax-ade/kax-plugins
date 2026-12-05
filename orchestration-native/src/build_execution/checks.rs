//! Frozen owner-selected argv checks. No model reply selects a command, shell or timeout.
use super::model::{Check, Evidence, Result};
use crate::coordinator::git;
use sha2::{Digest as _, Sha256};
use std::path::Path;
use std::process::Stdio;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt as _};

pub const STOPPED: &str = "Build stopped; the check process group was settled.";

#[cfg(unix)]
struct Process {
    child: tokio::process::Child,
    group: Option<rustix::process::Pid>,
}
#[cfg(unix)]
impl Process {
    fn new(child: tokio::process::Child) -> Result<Self> {
        let group = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 1)
            .and_then(rustix::process::Pid::from_raw)
            .ok_or("Check process has no owned group identity.")?;
        Ok(Self {
            child,
            group: Some(group),
        })
    }
    async fn kill(&mut self) -> Result<()> {
        if let Some(group) = self.group {
            match rustix::process::kill_process_group(group, rustix::process::Signal::KILL) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => {}
                // Darwin returns EPERM for a group containing only zombies. The same
                // positive inspection below applies to success and permission errors.
                #[cfg(target_os = "macos")]
                Err(rustix::io::Errno::PERM) => {}
                Err(e) => return Err(format!("Check group signal did not settle: {e}")),
            }
            let started = Instant::now();
            loop {
                if zombie_group(group).await? {
                    break;
                }
                if started.elapsed() >= Duration::from_secs(2) {
                    return Err("Check process group still has a live or unobservable member; custody remains held.".into());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        Ok(())
    }
    async fn wait(&mut self) -> Result<std::process::ExitStatus> {
        use rustix::process::{waitid, WaitId, WaitIdOptions};
        while let Some(group) = self.group {
            match waitid(
                WaitId::Pid(group),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
            ) {
                Ok(Some(_)) => {
                    self.kill().await?;
                    self.group = None;
                    break;
                }
                Ok(None) => tokio::time::sleep(Duration::from_millis(20)).await,
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => {
                    if e == rustix::io::Errno::CHILD {
                        self.group = None;
                    }
                    return Err(e.to_string());
                }
            }
        }
        self.child.wait().await.map_err(|e| e.to_string())
    }
}
#[cfg(unix)]
impl Drop for Process {
    fn drop(&mut self) {
        if let Some(group) = self.group {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
    }
}

#[cfg(windows)]
struct Process {
    child: tokio::process::Child,
    job: cadre_daemon_support::win_job::JobObject,
    terminated: bool,
}
#[cfg(windows)]
impl Process {
    fn new(child: tokio::process::Child) -> Result<Self> {
        let job = cadre_daemon_support::win_job::JobObject::new()
            .map_err(|e| format!("Check process job creation failed: {e}"))?;
        let pid = child.id().ok_or("Check process has no owned pid.")?;
        let raw = child
            .raw_handle()
            .ok_or("Check process has no owned handle.")?;
        job.assign_and_resume(raw, pid)
            .map_err(|e| format!("Check process could not join job object: {e}"))?;
        Ok(Self {
            child,
            job,
            terminated: false,
        })
    }
    async fn kill(&mut self) -> Result<()> {
        if self.terminated {
            return Ok(());
        }
        self.job
            .terminate(1)
            .map_err(|e| format!("Check job termination did not settle: {e}"))?;
        let started = Instant::now();
        loop {
            if self
                .job
                .active_pids()
                .map_err(|e| format!("Check job inspection failed: {e}"))?
                .is_empty()
            {
                self.terminated = true;
                return Ok(());
            }
            if started.elapsed() >= Duration::from_secs(2) {
                return Err("Check process group still has a live or unobservable member; custody remains held.".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    async fn wait(&mut self) -> Result<std::process::ExitStatus> {
        let status = self.child.wait().await.map_err(|e| e.to_string())?;
        // Terminate any lingering descendants that outlived the primary check process.
        self.kill().await?;
        Ok(status)
    }
}

#[cfg(unix)]
async fn zombie_group(group: rustix::process::Pid) -> Result<bool> {
    // Retaining our unreaped group leader prevents PGID reuse. Inspect all members,
    // including pipe-less descendants, before reaping it and releasing custody.
    // Darwin and procps both support this explicit all-process field format.
    let mut command = cadre_process::tokio_command("/bin/ps");
    command
        .args(["-A", "-o", "pid=,pgid=,stat="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or("Missing process inspection output.")?;
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        let mut bytes = vec![];
        (&mut stdout)
            .take(4 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|error| error.to_string())?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err("Process inspection exceeded its output bound.".to_string());
        }
        let status = child.wait().await.map_err(|error| error.to_string())?;
        if !status.success() {
            return Err("Process group inspection failed.".to_string());
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| "Check group inspection timed out.".to_string())??;
    let output = std::str::from_utf8(&result).map_err(|error| error.to_string())?;
    let mut leader = false;
    for line in output.lines() {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.len() != 3 {
            return Err("Malformed process group inspection.".into());
        }
        let pgid = fields[1]
            .parse::<i32>()
            .map_err(|error| error.to_string())?;
        if pgid != group.as_raw_nonzero().get() {
            continue;
        }
        if !fields[2].starts_with('Z') {
            return Ok(false);
        }
        let pid = fields[0]
            .parse::<i32>()
            .map_err(|error| error.to_string())?;
        leader |= pid == group.as_raw_nonzero().get();
    }
    Ok(leader)
}
struct Output {
    prefix: Vec<u8>,
    bytes: u64,
    digest: [u8; 32],
}
async fn output(mut input: impl AsyncRead + Unpin) -> Result<Output> {
    let mut digest = Sha256::new();
    let mut prefix = vec![];
    let mut total = 0u64;
    let mut buf = [0u8; 8192];
    loop {
        let count = input.read(&mut buf).await.map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        total = total
            .checked_add(count as u64)
            .ok_or("Check output counter overflow.")?;
        if total > 8 * 1024 * 1024 {
            return Err("Check output exceeded its 8 MiB stream bound.".into());
        }
        digest.update(&buf[..count]);
        let keep = (4096 - prefix.len()).min(count);
        prefix.extend_from_slice(&buf[..keep]);
    }
    Ok(Output {
        prefix,
        bytes: total,
        digest: digest.finalize().into(),
    })
}
pub async fn run(
    root: &Path,
    commit: &str,
    check: &Check,
    ceiling: Duration,
    cancel: Arc<AtomicBool>,
) -> Result<Evidence> {
    let admission_started = Instant::now();
    if cancel.load(Ordering::SeqCst) {
        return Err(STOPPED.into());
    }
    git::operations(root, None).await?;
    if git::head(root).await? != commit {
        return Err("Integration revision changed before check admission.".into());
    }
    let before = git::run(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=no"],
    )
    .await?;
    if !before.is_empty() {
        return Err("Commit tracked integration edits before checking them.".into());
    }
    let before_bytes = tracked_fingerprint(root, admission_started, ceiling, &cancel).await?;
    let mut command = cadre_process::tokio_command(&check.program);
    command
        .args(&check.args)
        .current_dir(crate::coordinator::strip_verbatim_path(root))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR");
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(cadre_daemon_support::win_job::SUSPENDED_NO_WINDOW_FLAGS);
    if cancel.load(Ordering::SeqCst) || admission_started.elapsed() >= ceiling {
        return Err(STOPPED.into());
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("Check could not start: {e}"))?;
    let stdout = child.stdout.take().ok_or("Missing check stdout.")?;
    let stderr = child.stderr.take().ok_or("Missing check stderr.")?;
    let mut child = Process::new(child)?;
    let mut out = tokio::spawn(output(stdout));
    let mut err = tokio::spawn(output(stderr));
    let started = Instant::now();
    let timeout = Duration::from_millis(check.timeout_ms)
        .min(ceiling.saturating_sub(admission_started.elapsed()));
    let cancelled = async {
        while !cancel.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let result: Result<(Option<std::process::ExitStatus>, bool)> = tokio::select! {
        result=child.wait()=>result.map(|status|(Some(status),false)),
        _=tokio::time::sleep(timeout)=>{match child.kill().await { Ok(())=>child.wait().await.map(|status|(Some(status),true)), Err(error)=>Err(error) }},
        _=cancelled=>{match child.kill().await { Ok(())=>child.wait().await.and(Err(STOPPED.into())), Err(error)=>Err(error) }}
    };
    // An unmanaged descendant may retain a pipe after the owned group settles. Bound the
    // drain as well, and abort both readers on every path instead of detaching them.
    let drained = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::try_join!(&mut out, &mut err).map_err(|e| e.to_string())
    })
    .await;
    out.abort();
    err.abort();
    let (out, err) = drained.map_err(|_| {
        "Check output settlement is uncertain; inspect retained work before resuming.".to_string()
    })??;
    let (status, timed_out) = result?;
    let (out, err) = (out?, err?);
    let mut hash = Sha256::new();
    hash.update(out.bytes.to_le_bytes());
    hash.update(out.digest);
    hash.update(err.bytes.to_le_bytes());
    hash.update(err.digest);
    let bytes = [out.prefix.clone(), err.prefix.clone()].concat();
    // Lossy UTF-8 can expand a retained byte prefix. Bound the rendered string separately.
    let mut rendered = String::from_utf8_lossy(&bytes).into_owned();
    let mut bound = rendered.len().min(8192);
    while !rendered.is_char_boundary(bound) {
        bound -= 1;
    }
    rendered.truncate(bound);
    let settlement = AtomicBool::new(false);
    let unchanged = git::head(root).await? == commit
        && tracked_fingerprint(root, Instant::now(), Duration::from_secs(2), &settlement).await?
            == before_bytes
        && git::run(
            root,
            &["status", "--porcelain=v1", "-z", "--untracked-files=no"],
        )
        .await?
        .is_empty();
    Ok(Evidence {
        commit: commit.into(),
        check_id: check.id.clone(),
        command_sha256: hex(&Sha256::digest(
            serde_json::to_vec(check).map_err(|e| e.to_string())?,
        )),
        exit_code: status.and_then(|s| s.code()),
        timed_out,
        output_sha256: hex(&hash.finalize()),
        output: rendered,
        omitted_bytes: out
            .bytes
            .saturating_add(err.bytes)
            .saturating_sub(bytes.len() as u64),
        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        unchanged,
    })
}

/// Compare actual tracked bytes and the index itself, independently of Git's stat cache,
/// assume-unchanged/skip-worktree bits, fsmonitor and status configuration.
async fn tracked_fingerprint(
    root: &Path,
    started: Instant,
    ceiling: Duration,
    cancel: &AtomicBool,
) -> Result<[u8; 32]> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt as _;
    #[cfg(windows)]
    use std::os::windows::fs::MetadataExt as _;
    let index = git::run(root, &["ls-files", "--stage", "-z"]).await?;
    let mut hash = Sha256::new();
    hash.update(index.as_bytes());
    for (count, entry) in index
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .enumerate()
    {
        if count >= 100_000 {
            return Err("Tracked-file check exceeded its entry bound.".into());
        }
        let (stage, name) = entry
            .split_once('\t')
            .ok_or("Malformed tracked index entry.")?;
        if !stage.ends_with(" 0") || stage.starts_with("160000 ") {
            return Err("Unmerged or nested tracked content cannot be checked.".into());
        }
        let path = crate::coordinator::join_relative(root, name);
        let meta = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        #[cfg(unix)]
        hash.update(meta.mode().to_le_bytes());
        #[cfg(windows)]
        hash.update(meta.file_attributes().to_le_bytes());
        hash.update(meta.len().to_le_bytes());
        if meta.file_type().is_symlink() {
            hash.update(
                std::fs::read_link(path)
                    .map_err(|error| error.to_string())?
                    .as_os_str()
                    .as_encoded_bytes(),
            );
        } else if meta.is_file() {
            let mut file = tokio::fs::File::open(path)
                .await
                .map_err(|error| error.to_string())?;
            let mut buffer = [0u8; 8192];
            loop {
                if cancel.load(Ordering::SeqCst) || started.elapsed() >= ceiling {
                    return Err(STOPPED.into());
                }
                let bytes = file
                    .read(&mut buffer)
                    .await
                    .map_err(|error| error.to_string())?;
                if bytes == 0 {
                    break;
                }
                hash.update(&buffer[..bytes]);
            }
        } else {
            return Err("Tracked path is no longer a regular file or symlink.".into());
        }
    }
    Ok(hash.finalize().into())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
