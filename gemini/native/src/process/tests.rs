//! The agent's spawn keeps a half-created socket out (#1532), and everything else about its
//! lifetime is what the SDK's `AcpAgent` did. Several cases run the same script through both and
//! compare.

use std::time::Duration;

use agent_client_protocol::schema::v1::InitializeRequest;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client, ConnectTo, ConnectionTo};

use super::AgentProcess;

/// `/bin/sh -c <script>`, as an agent config.
fn script(script: &str) -> AcpAgentConfig {
    AcpAgentConfig::new("/bin/sh").args(["-c", script])
}

/// Connects a client that never finishes on its own, so the agent's exit is what ends it.
async fn until_the_agent_exits(agent: impl ConnectTo<Client>) -> agent_client_protocol::Error {
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        Client.builder().name("test").connect_with(
            agent,
            async |_cx: ConnectionTo<Agent>| -> agent_client_protocol::Result<()> {
                futures::future::pending().await
            },
        ),
    )
    .await
    .expect("the agent's exit did not end the connection");
    outcome.expect_err("the agent exits non-zero, which is an error")
}

/// A fresh directory for one test's files.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("cadre-acp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// Whether `pid` is a live process. A zombie counts as dead: a killed orphan is reaped by whoever
/// adopts it, which in a container may be a PID 1 that never gets round to it.
fn running(pid: u32) -> bool {
    let out = cadre_process::command("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("run ps");
    let stat = String::from_utf8_lossy(&out.stdout);
    let stat = stat.trim();
    !stat.is_empty() && !stat.starts_with('Z')
}

/// What a person ends up reading, which is where an exit report goes.
fn message(error: &agent_client_protocol::Error) -> String {
    serde_json::to_string(error).expect("an error serializes")
}

/// A listening socket left in the state macOS gives every new socket for a moment: open, and not
/// yet marked close-on-exec. An agent forked by another thread in that moment sees exactly this.
#[cfg(target_os = "macos")]
fn listener_in_the_race_window() -> std::net::TcpListener {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    rustix::io::fcntl_setfd(&listener, rustix::io::FdFlags::empty())
        .expect("could not clear FD_CLOEXEC");
    listener
}

/// The fix. The probe reports on stderr and exits non-zero, so the report comes back in the exit
/// error. `[` is a shell builtin, so the `stat` of `/dev/fd/N` is the agent's own table.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn the_agent_does_not_inherit_a_socket_not_yet_marked_close_on_exec() {
    use std::os::fd::AsRawFd as _;
    let listener = listener_in_the_race_window();
    let fd = listener.as_raw_fd();
    let probe = format!(
        "if [ -S /dev/fd/{fd} ]; then echo probe=inherited >&2; else echo probe=closed >&2; fi; \
         exit 3"
    );

    // The control: the SDK's own spawn does hand the agent the socket, so the probe can see it.
    let unprotected = until_the_agent_exits(AcpAgent::new(script(&probe))).await;
    assert!(
        message(&unprotected).contains("probe=inherited"),
        "{unprotected:?}"
    );

    let protected = until_the_agent_exits(AgentProcess::new(script(&probe))).await;
    assert!(
        message(&protected).contains("probe=closed"),
        "{protected:?}"
    );
    drop(listener);
}

/// A failing agent is reported exactly as the SDK reported it: status and stderr, which is what
/// `failure::explain` reads.
#[tokio::test]
async fn a_failed_agent_is_reported_as_the_sdk_reported_it() {
    let failing = "echo 'gemini: not authenticated' >&2; exit 41";
    let sdk = until_the_agent_exits(AcpAgent::new(script(failing))).await;
    let ours = until_the_agent_exits(AgentProcess::new(script(failing))).await;
    assert_eq!(message(&ours), message(&sdk));
    assert!(message(&ours).contains("not authenticated"), "{ours:?}");
}

/// Only the last 64 KiB of a long stderr is kept, and the report says so, as the SDK's did.
#[tokio::test]
async fn a_long_stderr_is_cut_to_its_tail_as_the_sdk_cut_it() {
    let noisy = "i=0; while [ $i -lt 2000 ]; do \
                 echo \"line $i of a long stderr that overflows the capture\" >&2; \
                 i=$((i+1)); done; exit 1";
    let sdk = until_the_agent_exits(AcpAgent::new(script(noisy))).await;
    let ours = until_the_agent_exits(AgentProcess::new(script(noisy))).await;
    assert_eq!(message(&ours), message(&sdk));
    assert!(message(&ours).contains("stderr truncated"), "{ours:?}");
}

/// A program that does not exist fails the connection, with the SDK's error.
#[tokio::test]
async fn a_missing_agent_fails_as_the_sdk_failed() {
    let missing = AcpAgentConfig::new("/definitely/not/a/gemini");
    let sdk = until_the_agent_exits(AcpAgent::new(missing.clone())).await;
    let ours = until_the_agent_exits(AgentProcess::new(missing)).await;
    assert_eq!(message(&ours), message(&sdk));
}

/// A one-request ACP agent: it writes its pid to `pid_file`, answers `initialize` with the id it
/// was sent (the SDK's ids are strings), then reads until EOF.
fn one_request_agent(pid_file: &std::path::Path) -> AcpAgentConfig {
    script(&format!(
        r#"echo $$ > '{}'
read -r request
id=$(printf '%s' "$request" | sed 's/.*"id":\("[^"]*"\).*/\1/')
printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1}}}}\n' "$id"
while read -r _; do :; done"#,
        pid_file.display()
    ))
}

/// Runs the handshake and lets the client finish, then answers whether the agent outlived it.
async fn handshake(agent: impl ConnectTo<Client>, pid_file: &std::path::Path) -> bool {
    let version = tokio::time::timeout(
        Duration::from_secs(10),
        Client
            .builder()
            .name("test")
            .connect_with(agent, async |cx: ConnectionTo<Agent>| {
                let initialized = cx
                    .send_request(InitializeRequest::new(ProtocolVersion::V1))
                    .block_task()
                    .await?;
                Ok(initialized.protocol_version)
            }),
    )
    .await
    .expect("the session did not end")
    .expect("the handshake succeeds");
    assert_eq!(version, ProtocolVersion::V1);
    let pid: u32 = std::fs::read_to_string(pid_file)
        .expect("the agent wrote its pid")
        .trim()
        .parse()
        .expect("a pid");
    let gone = async {
        while running(pid) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), gone)
        .await
        .is_err()
}

/// The stdio is the protocol: a request goes out on stdin and its answer comes back on stdout.
/// And when the client is done the agent is gone, as with the SDK: `connect_with` drops the
/// transport as soon as the client returns, which closes the agent's stdin and kills its group.
/// (This agent would exit on the EOF alone; the kill is what the next case pins down.)
#[tokio::test]
async fn the_protocol_runs_over_the_agents_stdio_and_the_agent_ends_with_it() {
    let dir = scratch("handshake");
    let sdk = handshake(
        AcpAgent::new(one_request_agent(&dir.join("sdk.pid"))),
        &dir.join("sdk.pid"),
    )
    .await;
    let ours = handshake(
        AgentProcess::new(one_request_agent(&dir.join("ours.pid"))),
        &dir.join("ours.pid"),
    )
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!sdk, "the SDK's agent outlived the connection");
    assert!(!ours, "the agent outlived the connection");
}

/// Dropping the connection — `stop` — kills the agent's whole process group, so the program a
/// launcher started dies with the launcher.
#[tokio::test]
async fn dropping_the_connection_kills_the_agents_process_group() {
    let dir = scratch("group");
    let pid_file = dir.join("grandchild.pid");
    let launcher = format!(
        "sleep 60 & echo $! > '{}'; exec sleep 60",
        pid_file.display()
    );

    let connection = tokio::spawn(until_the_agent_exits(AgentProcess::new(script(&launcher))));
    let grandchild = async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = text.trim().parse::<u32>() {
                    return pid;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let grandchild = tokio::time::timeout(Duration::from_secs(10), grandchild)
        .await
        .expect("the launcher never started its program");
    assert!(running(grandchild), "the launcher's program is not running");

    connection.abort();
    let _ = connection.await;

    let gone = async {
        while running(grandchild) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let gone = tokio::time::timeout(Duration::from_secs(10), gone).await;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        gone.is_ok(),
        "the launcher's program outlived the connection"
    );
}
