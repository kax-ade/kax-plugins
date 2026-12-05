//! Starting the ACP agent through [`cadre_process`], and the process handling that comes with it
//! (#1532).
//!
//! # Why this is not `AcpAgent`
//!
//! The SDK's [`AcpAgent`](agent_client_protocol::AcpAgent) starts the agent with its own
//! `std::process::Command::new` and offers no way to change that `Command` before it spawns. On
//! macOS that spawn hands the agent any socket another daemon thread is halfway through creating
//! (see `cadre_process`'s crate docs, #1526), and the agent is long-lived, so a loopback listener or
//! an accepted connection caught there stays open for the life of a Gemini session.
//!
//! So [`AgentProcess`] takes the same [`AcpAgentConfig`] and does the spawn with
//! [`cadre_process::tokio_command`], then gives the SDK only the stdio, as a [`Lines`] transport.
//! Spawning is the easy half. `AcpAgent`'s `ConnectTo` impl also owns the agent's lifetime, and
//! everything below restates that behaviour as of `agent-client-protocol` 2.0.0, so that a Gemini
//! session starts, fails and ends exactly as it did:
//!
//! - **Process group.** On Unix the agent leads its own group, and ending the connection — or
//!   dropping it, which is how `GeminiAcpAdapter`'s `stop` works — `SIGKILL`s the whole group, so
//!   the `node` behind an `npx`-style launcher dies with it. On Windows only the child is killed.
//! - **Child exit.** The protocol races the child. A child that exits is reaped, its group is
//!   killed, and a non-zero exit fails the connection with `Process exited with <status>: <the
//!   last 64 KiB of stderr>`, which is what [`crate::failure::explain`] turns into the message a
//!   person reads. A child that exits `0` gives the protocol a one-second grace to finish.
//! - **Protocol end.** When the protocol ends first, the child gets the same grace to exit, and
//!   its exit is then reported as above; a child still running after it is killed.
//! - **Stdout closed.** Once the agent closes stdout, a pending write to its stdin gets the grace
//!   period and then fails, so an agent that stops reading cannot hold a write open forever.
//!
//! Not restated: the SDK's debug callback (`with_debug`), which nothing here used, and its
//! `tracing` events, which nothing in the workspace installs a subscriber for.
//!
//! Nothing in this file is copied from the SDK: it is the same behaviour written against tokio's
//! process and I/O types, which is what `cadre_process::tokio_command` returns.

use std::collections::VecDeque;

use std::pin::pin;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use agent_client_protocol::util::internal_error;
use agent_client_protocol::{AcpAgentConfig, Agent, Client, ConnectTo, Error, Lines};
use futures::future::{select, Either};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite};
use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin};

/// How much of the agent's stderr is kept for the exit report: the last 64 KiB.
const STDERR_TAIL: usize = 64 * 1024;
/// How much stderr is read at a time.
const STDERR_READ: usize = 8 * 1024;
/// How long one side of a shutdown waits for the other.
const GRACE: Duration = Duration::from_secs(1);

/// An ACP agent started through [`cadre_process::tokio_command`]. See the [module docs](self).
#[derive(Debug)]
pub(crate) struct AgentProcess {
    config: AcpAgentConfig,
    cwd: Option<std::path::PathBuf>,
}

impl AgentProcess {
    pub(crate) fn new(config: AcpAgentConfig) -> Self {
        Self { config, cwd: None }
    }

    pub(crate) fn with_cwd(mut self, cwd: &str) -> Self {
        self.cwd = (!cwd.is_empty()).then(|| std::path::PathBuf::from(cwd));
        self
    }

    fn sandbox_policy(&self) -> cadre_process::sandbox::Policy {
        let mut policy = cadre_process::sandbox::Policy::for_cwd(self.cwd.as_deref());
        policy.forward_env = self.config.environment().keys().cloned().collect();
        policy
    }

    fn spawn(&self) -> Result<Spawned, Error> {
        let policy = self.sandbox_policy();
        let mut command = cadre_process::sandbox::tokio_command(self.config.command(), policy)
            .map_err(Error::into_internal_error)?;
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        command
            .args(self.config.arguments())
            .envs(self.config.environment())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Its own group, so `ProcessGroup` can end the launcher and whatever it started together.
        #[cfg(unix)]
        command.process_group(0);
        // CREATE_NO_WINDOW: a GUI-launched daemon flashes a console per spawn without it.
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);

        let mut child = command.spawn().map_err(Error::into_internal_error)?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        // Guarded before anything can fail, so an early return still kills the agent.
        let group = ProcessGroup::new(child);
        Ok(Spawned {
            stdin: stdin.ok_or_else(|| internal_error("Failed to open stdin"))?,
            stdout: stdout.ok_or_else(|| internal_error("Failed to open stdout"))?,
            stderr: stderr.ok_or_else(|| internal_error("Failed to open stderr"))?,
            group,
        })
    }
}

struct Spawned {
    stdin: ChildStdin,
    stdout: tokio::process::ChildStdout,
    stderr: tokio::process::ChildStderr,
    group: ProcessGroup,
}

impl ConnectTo<Client> for AgentProcess {
    async fn connect_to(self, client: impl ConnectTo<Agent>) -> Result<(), Error> {
        let Spawned {
            stdin,
            stdout,
            stderr,
            group,
        } = self.spawn()?;

        let (stderr_tx, stderr_rx) = tokio::sync::oneshot::channel::<String>();
        let stderr_future = async move {
            let _ = stderr_tx.send(drain_stderr(stderr).await);
        };

        // Set once the agent closes stdout; see `write_line`.
        let (stdout_closed_tx, stdout_closed) = tokio::sync::watch::channel(false);
        let incoming = futures::stream::unfold(
            (BufReader::new(stdout).lines(), Some(stdout_closed_tx)),
            |(mut lines, mut closed)| async move {
                match lines.next_line().await {
                    Ok(Some(line)) => Some((Ok(line), (lines, closed))),
                    Err(error) => Some((Err(error), (lines, closed))),
                    Ok(None) => {
                        if let Some(closed) = closed.take() {
                            closed.send_replace(true);
                        }
                        None
                    }
                }
            },
        );
        let outgoing = futures::sink::unfold(
            (stdin, stdout_closed),
            |(mut stdin, mut stdout_closed), line: String| async move {
                write_line(&mut stdin, line, &mut stdout_closed).await?;
                Ok::<_, std::io::Error>((stdin, stdout_closed))
            },
        );

        let protocol = Box::pin(ConnectTo::<Client>::connect_to(
            Lines::new(Box::pin(outgoing), Box::pin(incoming)),
            client,
        ));
        let child = Box::pin(wait_for_exit(group, stderr_rx));

        let main = async {
            match select(protocol, child).await {
                // The protocol ended first: give the child the grace to exit, and report its exit.
                Either::Left((outcome, child)) => {
                    outcome?;
                    match tokio::time::timeout(GRACE, child).await {
                        Ok(exited) => report_exit(exited?).await,
                        // Dropping `child` drops its `ProcessGroup`, which kills it.
                        Err(_) => Ok(()),
                    }
                }
                // The child exited first: report it, and let a clean exit's protocol finish.
                Either::Right((exited, protocol)) => {
                    report_exit(exited?).await?;
                    tokio::time::timeout(GRACE, protocol)
                        .await
                        .unwrap_or(Ok(()))
                }
            }
        };

        // Stderr is read alongside, in this same future; once it hits EOF the rest carries on.
        let main = pin!(main);
        match select(main, pin!(stderr_future)).await {
            Either::Left((outcome, _)) => outcome,
            Either::Right(((), main)) => main.await,
        }
    }
}

/// The agent's process group, killed when this is dropped.
struct ProcessGroup {
    child: Child,
    /// Kept apart from `child` because tokio forgets the pid once the child has been reaped, and
    /// the group has to be killed after that too: a launcher can exit and leave the real agent
    /// running in its group.
    #[cfg_attr(not(unix), allow(dead_code))]
    pid: Option<u32>,
}

impl ProcessGroup {
    fn new(child: Child) -> Self {
        let pid = child.id();
        Self { child, pid }
    }

    async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        self.child.wait().await
    }

    fn terminate(&mut self) {
        // The child leads its group (see `AgentProcess::spawn`), so the group's id is its pid.
        // `ESRCH` just means the group is gone already.
        #[cfg(unix)]
        if let Some(pid) = self
            .pid
            .and_then(|pid| i32::try_from(pid).ok())
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        // Windows has no group to signal; on Unix this is a harmless second tap.
        let _ = self.child.start_kill();
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.terminate();
    }
}

struct Exited {
    group: ProcessGroup,
    status: ExitStatus,
    stderr: tokio::sync::oneshot::Receiver<String>,
}

async fn wait_for_exit(
    mut group: ProcessGroup,
    stderr: tokio::sync::oneshot::Receiver<String>,
) -> Result<Exited, Error> {
    let status = group
        .wait()
        .await
        .map_err(|e| internal_error(format!("Failed to wait for process: {e}")))?;
    Ok(Exited {
        group,
        status,
        stderr,
    })
}

/// `Ok` for a clean exit; otherwise the status and whatever stderr arrives within the grace.
async fn report_exit(exited: Exited) -> Result<(), Error> {
    let Exited {
        mut group,
        status,
        stderr,
    } = exited;
    // A launcher may exit while a descendant still holds stderr open; end the group first, so
    // that stderr reaches EOF.
    group.terminate();
    if status.success() {
        return Ok(());
    }
    let stderr = match tokio::time::timeout(GRACE, stderr).await {
        Ok(Ok(stderr)) => stderr,
        _ => String::new(),
    };
    Err(internal_error(if stderr.is_empty() {
        format!("Process exited with {status}")
    } else {
        format!("Process exited with {status}: {stderr}")
    }))
}

/// The last [`STDERR_TAIL`] bytes of `stderr`, with a note when anything before them was dropped.
/// A read error ends the capture where it is rather than failing the session.
async fn drain_stderr(mut stderr: impl AsyncRead + Unpin) -> String {
    let mut tail = VecDeque::<u8>::new();
    let mut truncated = false;
    let mut buffer = vec![0; STDERR_READ];
    loop {
        let read = match stderr.read(&mut buffer).await {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => break,
        };
        tail.extend(&buffer[..read]);
        if tail.len() > STDERR_TAIL {
            truncated = true;
            let excess = tail.len() - STDERR_TAIL;
            tail.drain(..excess);
        }
    }
    let text = String::from_utf8_lossy(tail.make_contiguous()).into_owned();
    if truncated {
        format!("[stderr truncated; showing last {STDERR_TAIL} bytes]\n{text}")
    } else {
        text
    }
}

/// Write one JSON-RPC line. Once the agent has closed stdout, the write gets [`GRACE`] to finish.
async fn write_line(
    stdin: &mut (impl AsyncWrite + Unpin),
    line: String,
    stdout_closed: &mut tokio::sync::watch::Receiver<bool>,
) -> std::io::Result<()> {
    let mut bytes = line.into_bytes();
    bytes.push(b'\n');
    let write = async {
        stdin.write_all(&bytes).await?;
        stdin.flush().await
    };
    let mut write = pin!(write);
    let closed = tokio::select! {
        biased;
        outcome = &mut write => return outcome,
        // `Err` is the stream being dropped without reaching EOF, which is not a close.
        closed = stdout_closed.wait_for(|closed| *closed) => closed.is_ok(),
    };
    if !closed {
        return write.await;
    }
    tokio::time::timeout(GRACE, write)
        .await
        .unwrap_or_else(|_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "Agent closed its protocol output but pending protocol output did not drain \
                 within {GRACE:?}"
                ),
            ))
        })
}

// Unix-only: every case drives a `/bin/sh` script as the agent.
#[cfg(all(test, unix))]
mod tests;

#[cfg(test)]
mod sandbox_tests {
    use super::*;

    #[test]
    fn acp_grants_its_project_and_forwards_configured_environment_names() {
        let project = tempfile::tempdir().unwrap();
        let agent = AgentProcess::new(AcpAgentConfig::new("agent").env("ACP_SETTING", "value"))
            .with_cwd(project.path().to_str().unwrap());
        let policy = agent.sandbox_policy();
        let cwd = policy.cwd.as_ref().unwrap();
        assert_eq!(
            std::fs::canonicalize(cwd).unwrap(),
            std::fs::canonicalize(project.path()).unwrap(),
        );
        assert!(policy.allow_write.contains(cwd));
        assert_eq!(policy.forward_env, vec!["ACP_SETTING"]);
    }
}
