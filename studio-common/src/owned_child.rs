//! Process-tree custody wrapper for spawned helper binaries.
//!
//! Only this owner can reap the process-group leader. On macOS, observe exit without reaping it,
//! kill the remaining group, and only then release the PID. On Windows, bind the child and its
//! descendants to a `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Job Object so cancellation, timeout,
//! exit, or drop terminates the entire process tree.

use std::io;
#[cfg(target_os = "macos")]
use std::time::Duration;

use tokio::process::{Child, Command};

pub struct OwnedChild {
    pub child: Child,
    #[cfg(target_os = "macos")]
    pub group: Option<rustix::process::Pid>,
    #[cfg(windows)]
    pub job: Option<cadre_daemon_support::win_job::JobObject>,
}

impl OwnedChild {
    #[cfg(not(windows))]
    pub fn new(child: Child) -> io::Result<Self> {
        #[cfg(target_os = "macos")]
        let group = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .filter(|pid| *pid > 1)
            .and_then(rustix::process::Pid::from_raw)
            .ok_or_else(|| io::Error::other("Child has no owned process group"))?;
        Ok(Self {
            child,
            #[cfg(target_os = "macos")]
            group: Some(group),
        })
    }

    /// Spawn `command` under process-tree custody. On Windows, starts the child suspended
    /// (`CREATE_NO_WINDOW | CREATE_SUSPENDED`), assigns it to a fresh Job Object, and resumes its
    /// threads so no descendant can escape before assignment.
    pub fn spawn(mut command: Command) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let job = cadre_daemon_support::win_job::JobObject::new()?;
            command.creation_flags(cadre_daemon_support::win_job::SUSPENDED_NO_WINDOW_FLAGS);
            let mut child = command.spawn()?;
            let raw = child
                .raw_handle()
                .ok_or_else(|| io::Error::other("Child has no Windows process handle"))?;
            let pid = child
                .id()
                .ok_or_else(|| io::Error::other("Child has no Windows PID"))?;
            if let Err(err) = job.assign_and_resume(raw, pid) {
                let _ = child.start_kill();
                return Err(err);
            }
            Ok(Self {
                child,
                job: Some(job),
            })
        }
        #[cfg(not(windows))]
        {
            Self::new(command.spawn()?)
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn take_stdin(&mut self) -> Option<tokio::process::ChildStdin> {
        self.child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<tokio::process::ChildStdout> {
        self.child.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<tokio::process::ChildStderr> {
        self.child.stderr.take()
    }

    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    pub async fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        #[cfg(target_os = "macos")]
        if let Some(group) = self.group {
            use rustix::process::{waitid, WaitId, WaitIdOptions};
            loop {
                match waitid(
                    WaitId::Pid(group),
                    WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
                ) {
                    Ok(Some(_)) => {
                        self.kill_group();
                        break;
                    }
                    Ok(None) => tokio::time::sleep(Duration::from_millis(20)).await,
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(error) => {
                        if error == rustix::io::Errno::CHILD {
                            self.group = None;
                        }
                        return Err(error.into());
                    }
                }
            }
        }
        let status = self.child.wait().await?;
        #[cfg(windows)]
        self.kill_group();
        Ok(status)
    }

    pub fn kill_group(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(group) = self.group.take() {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let _ = job.terminate(1);
        }
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        self.kill_group();
    }
}
